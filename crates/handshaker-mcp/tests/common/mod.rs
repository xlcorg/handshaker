//! Shared fixture and in-memory MCP client for the server tests.
//! Each integration-test crate compiles this module on its own, so helpers that
//! only one of them calls are unused in the other.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use handshaker_core::collections::{
    Collection, CollectionId, Item, ItemId, MetadataRow, RequestTemplate, SavedRequest,
};
use handshaker_core::env::Environment;
use handshaker_core::grpc::{ContractCache, GrpcTransport};
use handshaker_core::http::HttpTransport;
use handshaker_core::mcp::{store_mcp_config, McpConfig};
use handshaker_core::persist::{atomic_write_json, Envelope};
use handshaker_mcp::HandshakerServer;
use indexmap::IndexMap;
use rmcp::model::{CallToolRequestParams, CallToolResult, ProtocolVersion};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::{ClientLifecycleMode, ClientServiceExt, ServiceError};
use serde_json::Value;
use uuid::Uuid;

/// An `isError` tool result, or a JSON-RPC protocol error.
#[derive(Debug)]
pub enum CallError {
    /// Tool result with `isError: true`. The message is the text content.
    Tool(String),
    /// JSON-RPC `error` object. `code` is the numeric code, such as `-32603`.
    Protocol { code: i32, message: String },
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Tool(message) => write!(f, "isError: {message}"),
            CallError::Protocol { code, message } => write!(f, "JSON-RPC {code}: {message}"),
        }
    }
}

impl CallError {
    /// The tool-result text. Panics when the failure was a JSON-RPC error.
    pub fn expect_tool(self) -> String {
        match self {
            CallError::Tool(message) => message,
            CallError::Protocol { code, message } => {
                panic!("expected an isError tool result, got JSON-RPC {code}: {message}")
            }
        }
    }

    /// The protocol-error message when `code` matches. Panics on a tool result.
    pub fn expect_protocol(self, code: i32) -> String {
        match self {
            CallError::Protocol { code: got, message } if got == code => message,
            CallError::Protocol { code: got, message } => {
                panic!("expected JSON-RPC {code}, got {got}: {message}")
            }
            CallError::Tool(message) => {
                panic!("expected JSON-RPC {code}, got an isError tool result: {message}")
            }
        }
    }
}

pub struct Session {
    pub client: RunningService<RoleClient, ()>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Drive `server` over rmcp's in-memory byte pipe (`tokio::io::duplex`).
/// The client uses the legacy `initialize` handshake.
pub async fn connect(server: HandshakerServer) -> Session {
    connect_with(server, ClientLifecycleMode::Initialize).await
}

/// Same pipe as [`connect`], speaking `server/discover` at protocol 2026-07-28.
pub async fn connect_discovered(server: HandshakerServer) -> Session {
    connect_with(
        server,
        ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        },
    )
    .await
}

async fn connect_with(server: HandshakerServer, lifecycle: ClientLifecycleMode) -> Session {
    let (server_io, client_io) = tokio::io::duplex(1024 * 1024);
    let server_task = tokio::spawn(async move {
        let running = server
            .serve(server_io)
            .await
            .expect("mcp server failed to start");
        let _ = running.waiting().await;
    });
    let client =
        ().serve_with_lifecycle(client_io, lifecycle)
            .await
            .expect("mcp client failed to start");
    Session {
        client,
        server: server_task,
    }
}

pub async fn call(session: &Session, name: &str, args: Value) -> Result<Value, CallError> {
    let params = match args.as_object() {
        Some(object) => CallToolRequestParams::new(name.to_string()).with_arguments(object.clone()),
        None => CallToolRequestParams::new(name.to_string()),
    };
    match session.client.call_tool(params).await {
        Ok(result) if result.is_error.unwrap_or(false) => Err(CallError::Tool(tool_text(&result))),
        Ok(result) => Ok(result.structured_content.unwrap_or(Value::Null)),
        Err(ServiceError::McpError(error)) => Err(CallError::Protocol {
            code: error.code.0,
            message: error.message.into_owned(),
        }),
        Err(err) => Err(CallError::Protocol {
            code: 0,
            message: err.to_string(),
        }),
    }
}

fn tool_text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|text| text.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn env(name: &str, vars: &[(&str, &str)]) -> Environment {
    Environment {
        name: name.into(),
        variables: vars
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect::<IndexMap<_, _>>(),
        color: None,
    }
}

pub fn row(key: &str, value: &str) -> MetadataRow {
    MetadataRow {
        key: key.into(),
        value: value.into(),
        enabled: true,
    }
}

pub fn collection(id: Uuid, name: &str, items: Vec<Item>) -> Collection {
    Collection {
        id: CollectionId(id),
        name: name.into(),
        items,
        variables: IndexMap::from([("collection_secret".into(), "collection-secret-value".into())]),
        auth: handshaker_core::auth::SavedAuthConfig::None,
        default_tls: false,
        skip_tls_verify: false,
        pinned: false,
        description: None,
        created_at: 0.0,
        expanded: false,
        links: vec![],
    }
}

pub fn request(id: Uuid, name: &str, template: RequestTemplate) -> Item {
    Item::Request(SavedRequest {
        id: ItemId(id),
        name: name.into(),
        last_used_at: None,
        use_count: 0,
        template,
    })
}

pub fn write_config(dir: &Path, config: &McpConfig) {
    store_mcp_config(dir, config).unwrap();
}

pub fn write_environments(dir: &Path, environments: &[Environment]) {
    atomic_write_json(
        &dir.join("environments.json"),
        &Envelope::new(environments.to_vec()),
    )
    .unwrap();
}

pub fn write_collection(dir: &Path, collection: &Collection) {
    let collections = dir.join("collections");
    std::fs::create_dir_all(&collections).unwrap();
    atomic_write_json(
        &collections.join(format!("{}.json", collection.id.0)),
        &Envelope::new(collection),
    )
    .unwrap();
}

pub fn write_bundle(path: &Path, collections: Vec<Collection>, environments: Vec<Environment>) {
    handshaker_core::bundle::write_bundle(
        path,
        &handshaker_core::bundle::Bundle::new(collections, environments),
    )
    .unwrap();
}

pub fn config(
    enabled: bool,
    envs: &[Uuid],
    requests: &[Uuid],
    timeout_ms: u64,
    max_bytes: usize,
) -> McpConfig {
    McpConfig {
        enabled,
        allowed_env_ids: envs.iter().copied().collect(),
        allowed_request_ids: requests.iter().copied().collect(),
        default_timeout_ms: timeout_ms,
        max_response_bytes: max_bytes,
        extra_redacted_headers: vec!["X-Custom".into()],
    }
}

pub fn server(
    dir: &Path,
    bundle: Option<PathBuf>,
    grpc: Arc<dyn GrpcTransport>,
    http: Arc<dyn HttpTransport>,
    cache: Arc<dyn ContractCache>,
) -> HandshakerServer {
    HandshakerServer::injected(dir.to_path_buf(), bundle, grpc, http, cache)
}

pub fn json_text(value: &Value) -> String {
    value.to_string()
}
