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
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::ServiceError;
use serde_json::Value;
use uuid::Uuid;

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
pub async fn connect(server: HandshakerServer) -> Session {
    let (server_io, client_io) = tokio::io::duplex(1024 * 1024);
    let server_task = tokio::spawn(async move {
        let running = server
            .serve(server_io)
            .await
            .expect("mcp server failed to start");
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.expect("mcp client failed to start");
    Session {
        client,
        server: server_task,
    }
}

pub async fn call(session: &Session, name: &str, args: Value) -> Result<Value, String> {
    let params = match args.as_object() {
        Some(object) => CallToolRequestParams::new(name.to_string()).with_arguments(object.clone()),
        None => CallToolRequestParams::new(name.to_string()),
    };
    match session.client.call_tool(params).await {
        Ok(result) if result.is_error.unwrap_or(false) => Err(tool_text(&result)),
        Ok(result) => Ok(result.structured_content.unwrap_or(Value::Null)),
        Err(err) => Err(explain(&err)),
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

fn explain(err: &ServiceError) -> String {
    err.to_string()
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
