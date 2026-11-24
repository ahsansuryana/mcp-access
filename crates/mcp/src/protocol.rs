//! MCP protocol engine: transport-independent request handling.
//!
//! The engine is *dual-era* and stateless (no session ids):
//! * **Legacy** clients (`2025-03-26` .. `2025-11-25`) open with `initialize`; the handshake is
//!   answered but no session is created, which the spec allows.
//! * **Modern** clients (`2026-07-28`) carry the protocol version in `params._meta` and in the
//!   `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` headers, which are validated against
//!   the body. Results carry `resultType`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine as _;
use mcp_access_tools::{Content, ToolOutput};
use serde_json::{Map, Value, json};

use crate::jsonrpc::{
    HEADER_MISMATCH, INTERNAL_ERROR, INVALID_PARAMS, Incoming, METHOD_NOT_FOUND, RpcError,
    UNSUPPORTED_PROTOCOL_VERSION, failure, parse, success,
};

/// The stateless revision.
pub const MODERN_VERSION: &str = "2026-07-28";
/// Every version this server speaks, newest first.
pub const SUPPORTED_VERSIONS: [&str; 4] =
    [MODERN_VERSION, "2025-11-25", "2025-06-18", "2025-03-26"];
const LEGACY_LATEST: &str = "2025-11-25";
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// Boxed future, so [`ToolHost`] stays object-safe without extra crates.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A tool as advertised in `tools/list`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    /// Unique name.
    pub name: String,
    /// Description for the model.
    pub description: String,
    /// JSON Schema of the arguments.
    pub input_schema: Value,
}

/// Where tools come from and how they run (approval, audit and limits live behind this).
pub trait ToolHost: Send + Sync {
    /// Tools currently available.
    fn list_tools(&self) -> Vec<ToolInfo>;
    /// Run a tool. Failures are reported as an error result, never as a protocol error.
    fn call_tool<'a>(&'a self, name: &'a str, arguments: Value) -> BoxFuture<'a, ToolOutput>;
}

/// Server identity shown to clients.
#[derive(Debug, Clone)]
pub struct ServerInfo {
    /// Server name.
    pub name: String,
    /// Server version.
    pub version: String,
    /// Optional usage hints for the model.
    pub instructions: Option<String>,
}

/// The MCP-relevant HTTP headers of one request.
#[derive(Debug, Clone, Default)]
pub struct RequestHeaders {
    /// `MCP-Protocol-Version`.
    pub protocol_version: Option<String>,
    /// `Mcp-Method`.
    pub method: Option<String>,
    /// `Mcp-Name`.
    pub name: Option<String>,
}

/// What the transport must send back.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// A JSON body with an HTTP status.
    Json {
        /// HTTP status code.
        status: u16,
        /// JSON-RPC response.
        body: Value,
    },
    /// `202 Accepted` with no body (notifications).
    Accepted,
}

impl Outcome {
    fn json(status: u16, body: Value) -> Self {
        Self::Json { status, body }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    Legacy,
    Modern,
}

/// Handles one MCP message at a time.
pub struct Engine {
    host: Arc<dyn ToolHost>,
    info: ServerInfo,
}

impl Engine {
    /// Engine serving `host`.
    pub fn new(host: Arc<dyn ToolHost>, info: ServerInfo) -> Self {
        Self { host, info }
    }

    /// Handle one HTTP POST body.
    pub async fn handle(&self, headers: &RequestHeaders, body: &[u8]) -> Outcome {
        let msg = match parse(body) {
            Ok(m) => m,
            Err(e) => return Outcome::json(400, failure(&Value::Null, &e)),
        };
        let era = match detect_era(headers, &msg) {
            Ok(era) => era,
            Err((status, err)) => {
                let id = match &msg {
                    Incoming::Request { id, .. } => id.clone(),
                    Incoming::Notification { .. } => Value::Null,
                };
                return Outcome::json(status, failure(&id, &err));
            }
        };
        match msg {
            Incoming::Notification { .. } => Outcome::Accepted,
            Incoming::Request { id, method, params } => {
                self.dispatch(era, &id, &method, &params).await
            }
        }
    }

    async fn dispatch(&self, era: Era, id: &Value, method: &str, params: &Value) -> Outcome {
        let result = match method {
            "initialize" => self.initialize(params),
            "ping" => Ok(json!({})),
            "server/discover" => Ok(self.discover()),
            "tools/list" => Ok(self.tools_list(era)),
            "tools/call" => self.tools_call(params).await,
            _ => {
                let status = if era == Era::Modern { 404 } else { 200 };
                let err = RpcError::new(METHOD_NOT_FOUND, format!("method not found: {method}"));
                return Outcome::json(status, failure(id, &err));
            }
        };
        match result {
            Ok(value) => Outcome::json(200, success(id, finish(era, value))),
            Err(err) => Outcome::json(200, failure(id, &err)),
        }
    }

    fn initialize(&self, params: &Value) -> Result<Value, RpcError> {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "protocolVersion is required"))?;
        let negotiated = SUPPORTED_VERSIONS
            .iter()
            .skip(1) // the modern revision has no initialize handshake
            .find(|v| **v == requested)
            .copied()
            .unwrap_or(LEGACY_LATEST);
        let mut result = json!({
            "protocolVersion": negotiated,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": self.info.name, "version": self.info.version },
        });
        if let (Some(text), Some(obj)) = (&self.info.instructions, result.as_object_mut()) {
            obj.insert("instructions".into(), json!(text));
        }
        Ok(result)
    }

    fn discover(&self) -> Value {
        let mut result = json!({
            "supportedVersions": [MODERN_VERSION],
            "capabilities": { "tools": { "listChanged": false } },
            "_meta": {
                META_SERVER_INFO: { "name": self.info.name, "version": self.info.version }
            },
            "ttlMs": 0,
            "cacheScope": "private",
        });
        if let (Some(text), Some(obj)) = (&self.info.instructions, result.as_object_mut()) {
            obj.insert("instructions".into(), json!(text));
        }
        result
    }

    fn tools_list(&self, era: Era) -> Value {
        let tools: Vec<Value> = self
            .host
            .list_tools()
            .into_iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": t.input_schema,
                })
            })
            .collect();
        let mut result = json!({ "tools": tools });
        if era == Era::Modern {
            if let Some(obj) = result.as_object_mut() {
                // The tool set depends on settings the user can change at any time.
                obj.insert("ttlMs".into(), json!(0));
                obj.insert("cacheScope".into(), json!("private"));
            }
        }
        result
    }

    async fn tools_call(&self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "params.name must be a string"))?;
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(v @ Value::Object(_)) => v.clone(),
            Some(_) => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "params.arguments must be an object",
                ));
            }
        };
        if !self.host.list_tools().iter().any(|t| t.name == name) {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("unknown or disabled tool: {name}"),
            ));
        }
        let output = self.host.call_tool(name, arguments).await;
        Ok(render_output(&output))
    }
}

/// Modern results carry `resultType`.
fn finish(era: Era, mut value: Value) -> Value {
    if era == Era::Modern {
        if let Some(obj) = value.as_object_mut() {
            obj.insert("resultType".into(), json!("complete"));
        }
    }
    value
}

fn render_output(out: &ToolOutput) -> Value {
    let content: Vec<Value> = out
        .content
        .iter()
        .map(|c| match c {
            Content::Text(t) => json!({ "type": "text", "text": t }),
            Content::Image { data, mime } => {
                json!({ "type": "image", "data": data, "mimeType": mime })
            }
        })
        .collect();
    json!({ "content": content, "isError": out.is_error })
}

type Rejection = (u16, RpcError);

fn header_mismatch(msg: impl Into<String>) -> Rejection {
    (400, RpcError::new(HEADER_MISMATCH, msg))
}

fn unsupported(requested: &str) -> Rejection {
    (
        400,
        RpcError::with_data(
            UNSUPPORTED_PROTOCOL_VERSION,
            "Unsupported protocol version",
            json!({ "supported": SUPPORTED_VERSIONS, "requested": requested }),
        ),
    )
}

/// Decide which revision the request speaks and validate the headers that revision requires.
fn detect_era(headers: &RequestHeaders, msg: &Incoming) -> Result<Era, Rejection> {
    if msg.method() == "initialize" {
        return Ok(Era::Legacy);
    }
    let meta_version = msg
        .params()
        .get("_meta")
        .and_then(|m| m.get(META_VERSION))
        .and_then(Value::as_str);
    let header = headers.protocol_version.as_deref();

    let Some(version) = meta_version else {
        return match header {
            // Clients older than 2025-06-18 send no header at all.
            None => Ok(Era::Legacy),
            Some(h) if h != MODERN_VERSION && SUPPORTED_VERSIONS.contains(&h) => Ok(Era::Legacy),
            Some(h) if h == MODERN_VERSION => Err(header_mismatch(
                "MCP-Protocol-Version is 2026-07-28 but params._meta carries no protocol version",
            )),
            Some(h) => Err(unsupported(h)),
        };
    };

    if header != Some(version) {
        return Err(header_mismatch(
            "MCP-Protocol-Version header is missing or does not match params._meta",
        ));
    }
    if version != MODERN_VERSION {
        return Err(unsupported(version));
    }
    if let Incoming::Request { method, params, .. } = msg {
        if headers.method.as_deref() != Some(method.as_str()) {
            return Err(header_mismatch(
                "Mcp-Method header is missing or does not match the request method",
            ));
        }
        if method == "tools/call" {
            let expected = params.get("name").and_then(Value::as_str).unwrap_or("");
            let actual = headers.name.as_deref().and_then(decode_header_value);
            if actual.as_deref() != Some(expected) {
                return Err(header_mismatch(
                    "Mcp-Name header is missing or does not match params.name",
                ));
            }
        }
    }
    Ok(Era::Modern)
}

/// Decode a header value that may use the `=?base64?...?=` sentinel format.
fn decode_header_value(raw: &str) -> Option<String> {
    match raw
        .strip_prefix("=?base64?")
        .and_then(|rest| rest.strip_suffix("?="))
    {
        Some(b64) => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
            String::from_utf8(bytes).ok()
        }
        None => Some(raw.to_string()),
    }
}

/// Used by the transport when a handler panics or fails unexpectedly.
pub fn internal_error_body() -> Value {
    failure(
        &Value::Null,
        &RpcError::new(INTERNAL_ERROR, "internal error"),
    )
}

#[cfg(test)]
mod tests;
