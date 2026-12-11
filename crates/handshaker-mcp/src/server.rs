//! Five MCP tools over a Handshaker data directory.
//!
//! Every call re-reads `mcp_config.json` and the stores. Allowlists are checked
//! here, before `Sender` runs: a tool annotation is not the security boundary.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use handshaker_core::auth::oauth2::Oauth2TokenProvider;
use handshaker_core::auth::TokenSource;
use handshaker_core::collections::tree::find_item;
use handshaker_core::collections::{
    Collection, Item, ItemId, MetadataRow, RequestTemplate, SavedRequest,
};
use handshaker_core::env::Environment;
use handshaker_core::error::CoreError;
use handshaker_core::grpc::{
    read_contract_cache, CallOptions, ContractCache, ContractProbe, ContractQuery, ContractRead,
    GrpcTransport, TonicTransport,
};
use handshaker_core::http::{HttpCallOptions, HttpTransport};
use handshaker_core::mcp::{environment_id, McpConfig};
use handshaker_core::send::Sender;
use handshaker_core::vars::builtins::SystemBuiltins;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::ErrorCode;
use rmcp::{tool, tool_handler, tool_router, ErrorData, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use crate::output::{self, DescribeMethod, GetRequest, HistoryPage, ListRequests, SendReportOut};
use crate::snapshot::{self, Snapshot};

const HISTORY_LIMIT_MAX: u64 = 50;

enum Mode {
    Production,
    Injected {
        grpc: Arc<dyn GrpcTransport>,
        http: Arc<dyn HttpTransport>,
        cache: Arc<dyn ContractCache>,
    },
}

struct Inner {
    data_dir: PathBuf,
    bundle: Option<PathBuf>,
    mode: Mode,
}

/// Stdio MCP server. Clone is cheap: the router and the directory are shared.
#[derive(Clone)]
pub struct HandshakerServer {
    tool_router: ToolRouter<Self>,
    inner: Arc<Inner>,
}

impl HandshakerServer {
    /// Production transports. Stores are read from `data_dir` on every call.
    /// `bundle`, when set, replaces collections and environments.
    pub fn production(data_dir: PathBuf, bundle: Option<PathBuf>) -> Self {
        Self::build(data_dir, bundle, Mode::Production)
    }

    /// Same disk reads as [`Self::production`], with the transports and contract
    /// cache supplied by the caller. Tests use this with `FakeTransport`.
    pub fn injected(
        data_dir: PathBuf,
        bundle: Option<PathBuf>,
        grpc: Arc<dyn GrpcTransport>,
        http: Arc<dyn HttpTransport>,
        cache: Arc<dyn ContractCache>,
    ) -> Self {
        Self::build(data_dir, bundle, Mode::Injected { grpc, http, cache })
    }

    fn build(data_dir: PathBuf, bundle: Option<PathBuf>, mode: Mode) -> Self {
        Self {
            tool_router: Self::tool_router(),
            inner: Arc::new(Inner {
                data_dir,
                bundle,
                mode,
            }),
        }
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListArgs {}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    request_id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DescribeArgs {
    request_id: String,
    /// Allowlisted environment id. Used only to resolve `{{var}}` in the address.
    #[serde(default)]
    env: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct QueryArg {
    key: String,
    value: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    request_id: String,
    /// Allowlisted environment id from `list_requests`.
    env: String,
    /// Replaces the saved body text for this call. Not written back.
    #[serde(default)]
    body_override: Option<String>,
    /// Replaces the saved HTTP query for this call. Refused for gRPC.
    #[serde(default)]
    query_override: Option<Vec<QueryArg>>,
    /// Milliseconds. Omitted uses `default_timeout_ms`. Larger than that is refused.
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HistoryArgs {
    /// At most 50. Omitted means 50.
    #[serde(default)]
    limit: Option<u64>,
}

#[tool_router]
impl HandshakerServer {
    /// Allowed requests and environments. Variable values are not included.
    #[tool(
        name = "list_requests",
        description = "List saved gRPC and HTTP requests and environments that mcp_config.json allows. Environment values are never returned, only variable key names. A disabled config is an error.",
        annotations(read_only_hint = true)
    )]
    async fn list_requests(
        &self,
        Parameters(_args): Parameters<ListArgs>,
    ) -> Result<Json<ListRequests>, ErrorData> {
        let snapshot = self.snapshot()?;
        self.ensure_enabled(&snapshot.config)?;
        Ok(Json(self.list(&snapshot)))
    }

    /// One allowed request template. Sensitive headers are redacted.
    #[tool(
        name = "get_request",
        description = "Return one allowlisted saved request: protocol, target, method, body template, HTTP query, auth kind, and headers. Sensitive header values are redacted. Auth secrets, variable values, target, and method cannot be overridden here.",
        annotations(read_only_hint = true)
    )]
    async fn get_request(
        &self,
        Parameters(args): Parameters<IdArgs>,
    ) -> Result<Json<GetRequest>, ErrorData> {
        let snapshot = self.snapshot()?;
        self.ensure_enabled(&snapshot.config)?;
        let id = parse_uuid(&args.request_id, "request_id")?;
        let (collection, request) = self.allowed_request(&snapshot, id)?;
        Ok(Json(output::get_request(
            collection,
            request,
            &snapshot.config.extra_redacted_headers,
        )))
    }

    /// Protobuf schema and skeleton for an allowed gRPC request.
    #[tool(
        name = "describe_method",
        description = "For an allowlisted gRPC request, return the protobuf input schema, output schema, and request skeleton from ContractRead. Optional env is an allowlisted environment id and is used only to resolve the address template.",
        annotations(read_only_hint = true)
    )]
    async fn describe_method(
        &self,
        Parameters(args): Parameters<DescribeArgs>,
    ) -> Result<Json<DescribeMethod>, ErrorData> {
        let snapshot = self.snapshot()?;
        self.ensure_enabled(&snapshot.config)?;
        let id = parse_uuid(&args.request_id, "request_id")?;
        let (collection, request) = self.allowed_request(&snapshot, id)?;
        let RequestTemplate::Grpc(template) = &request.template else {
            return Err(invalid("describe_method only applies to a gRPC request"));
        };
        let env = match &args.env {
            Some(env_id) => Some(self.allowed_env(&snapshot, parse_uuid(env_id, "env")?)?),
            None => None,
        };
        let timeout_ms = snapshot.config.default_timeout_ms.max(1);
        let read = self.contract_read()?;
        let answer = tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            read.read(
                &ContractProbe {
                    address_template: template.address_template.clone(),
                    tls_override: template.tls_override,
                },
                Some(collection),
                env,
                ContractQuery {
                    service: template.service.clone(),
                    method: template.method.clone(),
                    refresh: false,
                },
            ),
        )
        .await
        .map_err(|_| invalid(format!("deadline exceeded after {timeout_ms} ms")))?
        .map_err(core_err)?;
        let input = answer.bundle.input_schema.ok_or_else(|| {
            invalid(format!(
                "method {}/{} is not in the contract",
                template.service, template.method
            ))
        })?;
        let output = answer.bundle.output_schema.ok_or_else(|| {
            invalid(format!(
                "method {}/{} is not in the contract",
                template.service, template.method
            ))
        })?;
        let flags = answer
            .bundle
            .catalog
            .services
            .iter()
            .find(|service| service.full_name == template.service)
            .and_then(|service| {
                service
                    .methods
                    .iter()
                    .find(|method| method.name == template.method)
            });
        Ok(Json(DescribeMethod {
            service: template.service.clone(),
            method: template.method.clone(),
            client_streaming: flags.is_some_and(|method| method.client_streaming),
            server_streaming: flags.is_some_and(|method| method.server_streaming),
            input_schema: output::schema_out(&input),
            output_schema: output::schema_out(&output),
            skeleton: answer.bundle.skeleton,
        }))
    }

    /// Send one allowlisted saved request. Non-OK gRPC statuses are results.
    #[tool(
        name = "send_request",
        description = "Send one allowlisted saved request in an allowlisted environment via Handshaker's Sender. body_override, HTTP query_override, and timeout_ms may be set. Auth, headers, target, and method always come from the saved template and environment. A non-OK gRPC status is returned as a SendReport, not a transport failure. Sensitive response headers are redacted and large bodies are truncated.",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    async fn send_request(
        &self,
        Parameters(args): Parameters<SendArgs>,
    ) -> Result<Json<SendReportOut>, ErrorData> {
        let snapshot = self.snapshot()?;
        self.ensure_enabled(&snapshot.config)?;
        let request_id = parse_uuid(&args.request_id, "request_id")?;
        let (collection, request) = self.allowed_request(&snapshot, request_id)?;
        let env = self.allowed_env(&snapshot, parse_uuid(&args.env, "env")?)?;
        let template = apply_overrides(
            request.template.clone(),
            args.body_override.as_deref(),
            args.query_override.as_deref(),
        )?;
        let timeout_ms = bounded_timeout(args.timeout_ms, snapshot.config.default_timeout_ms)?;
        let max_bytes = snapshot.config.max_response_bytes;
        let extra = snapshot.config.extra_redacted_headers.clone();
        let sender = self.sender()?;
        // The transport cap drops a body instead of keeping a prefix, so the
        // call reads the whole response and the report below truncates it.
        let send = async {
            match &template {
                RequestTemplate::Grpc(template) => {
                    let report = sender
                        .send(
                            template,
                            Some(collection),
                            Some(env),
                            CallOptions {
                                max_message_bytes: usize::MAX,
                                phase_timeout: None,
                            },
                        )
                        .await?;
                    Ok(output::grpc_send_report(&report, max_bytes, &extra))
                }
                RequestTemplate::Http(template) => {
                    let report = sender
                        .send_http(
                            template,
                            Some(collection),
                            Some(env),
                            HttpCallOptions {
                                max_body_bytes: usize::MAX,
                            },
                        )
                        .await?;
                    Ok(output::http_send_report(&report, max_bytes, &extra))
                }
            }
        };
        let report = tokio::time::timeout(Duration::from_millis(timeout_ms), send)
            .await
            .map_err(|_| invalid(format!("deadline exceeded after {timeout_ms} ms")))?
            .map_err(core_err)?;
        Ok(Json(report))
    }

    /// Recent history for allowlisted requests, with redacted headers.
    #[tool(
        name = "get_history",
        description = "Return recent history records whose saved request is allowlisted. Sensitive headers are redacted and large bodies are truncated. Records for other requests are omitted.",
        annotations(read_only_hint = true)
    )]
    async fn get_history(
        &self,
        Parameters(args): Parameters<HistoryArgs>,
    ) -> Result<Json<HistoryPage>, ErrorData> {
        let snapshot = self.snapshot()?;
        self.ensure_enabled(&snapshot.config)?;
        let limit = history_limit(args.limit)?;
        let extra = &snapshot.config.extra_redacted_headers;
        let max_bytes = snapshot.config.max_response_bytes;
        let records = snapshot
            .history
            .iter()
            .filter(|record| {
                record.origin.is_some_and(|origin| {
                    snapshot
                        .config
                        .allowed_request_ids
                        .contains(&origin.request_id.0)
                })
            })
            .filter_map(|record| output::history_record(record, max_bytes, extra))
            .take(limit)
            .collect();
        Ok(Json(HistoryPage { records }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for HandshakerServer {}

impl HandshakerServer {
    fn snapshot(&self) -> Result<Snapshot, ErrorData> {
        snapshot::load(&self.inner.data_dir, self.inner.bundle.as_deref()).map_err(core_err)
    }

    fn ensure_enabled(&self, config: &McpConfig) -> Result<(), ErrorData> {
        if config.enabled {
            Ok(())
        } else {
            Err(invalid(
                "Handshaker MCP is disabled. Set enabled to true in mcp_config.json. Execution is refused.",
            ))
        }
    }

    fn list(&self, snapshot: &Snapshot) -> ListRequests {
        let mut requests = Vec::new();
        for collection in &snapshot.collections {
            collect_allowed(
                collection,
                &collection.items,
                &snapshot.config,
                &mut requests,
            );
        }
        requests.sort_by(|left, right| {
            left.collection
                .cmp(&right.collection)
                .then(left.name.cmp(&right.name))
                .then(left.id.cmp(&right.id))
        });
        let mut environments: Vec<_> = snapshot
            .environments
            .iter()
            .filter(|env| {
                snapshot
                    .config
                    .allowed_env_ids
                    .contains(&environment_id(&env.name))
            })
            .map(|env| {
                output::environment_summary(
                    &env.name,
                    environment_id(&env.name),
                    env.variables.keys().cloned().collect(),
                )
            })
            .collect();
        environments.sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));
        ListRequests {
            requests,
            environments,
        }
    }

    fn allowed_request<'a>(
        &self,
        snapshot: &'a Snapshot,
        id: Uuid,
    ) -> Result<(&'a Collection, &'a SavedRequest), ErrorData> {
        if !snapshot.config.allowed_request_ids.contains(&id) {
            return Err(invalid(format!("request {id} is not allowed")));
        }
        locate(&snapshot.collections, id)
            .ok_or_else(|| invalid(format!("request {id} is not in the loaded collections")))
    }

    fn allowed_env<'a>(
        &self,
        snapshot: &'a Snapshot,
        id: Uuid,
    ) -> Result<&'a Environment, ErrorData> {
        if !snapshot.config.allowed_env_ids.contains(&id) {
            return Err(invalid(format!("environment {id} is not allowed")));
        }
        snapshot
            .environments
            .iter()
            .find(|env| environment_id(&env.name) == id)
            .ok_or_else(|| {
                invalid(format!(
                    "environment {id} is not in the loaded environments"
                ))
            })
    }

    fn sender(&self) -> Result<Arc<Sender>, ErrorData> {
        match &self.inner.mode {
            Mode::Production => {
                let cache = Arc::new(
                    read_contract_cache(&self.inner.data_dir.join("contracts"))
                        .map_err(core_err)?,
                );
                let tokens: Arc<dyn TokenSource> = Arc::new(Oauth2TokenProvider::new());
                Sender::production(tokens, cache, env!("CARGO_PKG_VERSION"))
                    .map(Arc::new)
                    .map_err(core_err)
            }
            Mode::Injected { grpc, http, cache } => {
                let tokens: Arc<dyn TokenSource> = Arc::new(Oauth2TokenProvider::new());
                Ok(Arc::new(Sender::new(
                    grpc.clone(),
                    http.clone(),
                    tokens,
                    cache.clone(),
                    Arc::new(SystemBuiltins),
                )))
            }
        }
    }

    fn contract_read(&self) -> Result<Arc<ContractRead>, ErrorData> {
        match &self.inner.mode {
            Mode::Production => {
                let cache = Arc::new(
                    read_contract_cache(&self.inner.data_dir.join("contracts"))
                        .map_err(core_err)?,
                );
                Ok(Arc::new(ContractRead::new(
                    Arc::new(TonicTransport::new()),
                    cache,
                )))
            }
            Mode::Injected { grpc, cache, .. } => {
                Ok(Arc::new(ContractRead::new(grpc.clone(), cache.clone())))
            }
        }
    }
}

fn collect_allowed(
    collection: &Collection,
    items: &[Item],
    config: &McpConfig,
    out: &mut Vec<output::RequestSummary>,
) {
    for item in items {
        match item {
            Item::Folder(folder) => collect_allowed(collection, &folder.items, config, out),
            Item::Request(request) if config.allowed_request_ids.contains(&request.id.0) => {
                out.push(output::request_summary(collection, request));
            }
            Item::Request(_) => {}
        }
    }
}

fn locate(collections: &[Collection], id: Uuid) -> Option<(&Collection, &SavedRequest)> {
    let item_id = ItemId(id);
    for collection in collections {
        if let Some(Item::Request(request)) = find_item(&collection.items, item_id) {
            return Some((collection, request));
        }
    }
    None
}

fn apply_overrides(
    template: RequestTemplate,
    body_override: Option<&str>,
    query_override: Option<&[QueryArg]>,
) -> Result<RequestTemplate, ErrorData> {
    match template {
        RequestTemplate::Grpc(mut template) => {
            if query_override.is_some() {
                return Err(invalid("query_override applies to HTTP requests only"));
            }
            if let Some(body) = body_override {
                template.body_template = body.to_string();
            }
            Ok(RequestTemplate::Grpc(template))
        }
        RequestTemplate::Http(mut template) => {
            if let Some(rows) = query_override {
                template.query = rows
                    .iter()
                    .map(|row| MetadataRow {
                        key: row.key.clone(),
                        value: row.value.clone(),
                        enabled: true,
                    })
                    .collect();
            }
            if let Some(body) = body_override {
                template.body = match template.body {
                    handshaker_core::http::HttpBody::Text { .. } => {
                        handshaker_core::http::HttpBody::Text {
                            text: body.to_string(),
                        }
                    }
                    handshaker_core::http::HttpBody::Json { .. }
                    | handshaker_core::http::HttpBody::None
                    | handshaker_core::http::HttpBody::Form { .. } => {
                        handshaker_core::http::HttpBody::Json {
                            text: body.to_string(),
                        }
                    }
                };
            }
            Ok(RequestTemplate::Http(template))
        }
    }
}

fn bounded_timeout(requested: Option<u64>, default_ms: u64) -> Result<u64, ErrorData> {
    let cap = default_ms.max(1);
    match requested {
        None => Ok(cap),
        Some(0) => Err(invalid("timeout_ms must be at least 1")),
        Some(value) if value > cap => Err(invalid(format!(
            "timeout_ms {value} exceeds the configured limit of {cap} ms"
        ))),
        Some(value) => Ok(value),
    }
}

fn history_limit(requested: Option<u64>) -> Result<usize, ErrorData> {
    match requested {
        None => Ok(HISTORY_LIMIT_MAX as usize),
        Some(0) => Err(invalid("limit must be at least 1")),
        Some(value) => Ok(value.min(HISTORY_LIMIT_MAX) as usize),
    }
}

fn parse_uuid(value: &str, field: &str) -> Result<Uuid, ErrorData> {
    if value.is_empty() {
        return Err(invalid(format!("{field} is required")));
    }
    Uuid::parse_str(value).map_err(|_| invalid(format!("{field} is not a UUID")))
}

fn invalid(message: impl Into<String>) -> ErrorData {
    ErrorData {
        code: ErrorCode::INVALID_PARAMS,
        message: std::borrow::Cow::Owned(message.into()),
        data: None,
    }
}

fn core_err(err: CoreError) -> ErrorData {
    let code = match &err {
        CoreError::ResolveFailed { .. }
        | CoreError::InvalidUrl { .. }
        | CoreError::InvalidTarget(_)
        | CoreError::MethodKindMismatch { .. }
        | CoreError::ServiceNotFound { .. }
        | CoreError::MethodNotFound { .. }
        | CoreError::EncodeRequest(_) => ErrorCode::INVALID_PARAMS,
        _ => ErrorCode::INTERNAL_ERROR,
    };
    ErrorData {
        code,
        message: std::borrow::Cow::Owned(err.to_string()),
        data: None,
    }
}
