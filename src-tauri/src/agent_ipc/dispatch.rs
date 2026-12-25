//! The four agent calls. A snapshot taken before the call is the only config
//! that call sees, including while it is still running after MCP is turned off.

use std::collections::BTreeSet;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use handshaker_core::agent::redact::{redact_diagnostic, redact_header_value};
use handshaker_core::agent_wire::{
    AppliedOverrides, BodyOut, CallRequest, ExecutedRequest, NotReadReason, QueryRow,
    ResponseStatus, SendParams, SendReport, WireErrorCode, WireHeader, WireProtocol,
};
use handshaker_core::collections::tree::find_item;
use handshaker_core::collections::{
    Collection, Item, ItemId, MetadataRow, RequestTemplate, SavedRequest,
};
use handshaker_core::env::Environment;
use handshaker_core::error::CoreError;
use handshaker_core::grpc::{
    CallOptions, ContractProbe, ContractQuery, EnumNode, FieldNode, FieldValueKind, MessageNode,
    MessageSchema, ServiceCatalog,
};
use handshaker_core::history::{
    CallFault, CallId, CallOrigin, CallOutcome, CallRecord, CallStatus, HttpOutcome, RecordedBody,
    RecordedCall, RequestSource,
};
use handshaker_core::http::{HttpResponse, OnExceed, ResponseBody};
use handshaker_core::mcp::{environment_id, load_mcp_config, McpConfig};
use handshaker_core::send::SendOverrides;
use handshaker_core::{
    auth::{RequestAuth, SavedAuthConfig},
    http::HttpCallOptions,
};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{AgentHub, SharedDeps};

const GRPC_MAX_DECODE: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct LimitsSnap {
    pub enabled: bool,
    allowed_envs: BTreeSet<Uuid>,
    allowed_requests: BTreeSet<Uuid>,
    collections: Vec<Collection>,
    pub default_timeout_ms: u64,
    pub max_timeout_ms: u64,
    max_response_bytes: usize,
    extra_headers: Vec<String>,
}

impl LimitsSnap {
    pub fn wire(&self) -> handshaker_core::agent_wire::Limits {
        handshaker_core::agent_wire::Limits {
            default_timeout_ms: self.default_timeout_ms,
            max_timeout_ms: self.max_timeout_ms,
            max_response_bytes: self.max_response_bytes as u64,
        }
    }
}

pub fn load_limits(deps: &SharedDeps, include_requests: bool) -> Result<LimitsSnap, ()> {
    use handshaker_core::catalog::storage::{bind, execution_keys, require_ready};
    let _guard = deps.mcp_lock.lock().expect("mcp lock");
    require_ready(&deps.data_dir.join("collections")).map_err(|_| ())?;
    let mut cfg = load_mcp_config(&deps.data_dir).map_err(|_| ())?;
    // The handshake and catalog calls only need limits. Catalog transactions
    // read their own permissions and roots together under the same lock.
    if !include_requests || !cfg.enabled || cfg.allowed_request_ids.is_empty() {
        return Ok(bound(cfg));
    }
    let records = deps.collections.catalog_snapshot();
    if cfg.approvals.is_some() {
        bind(&mut cfg, &execution_keys(&records));
    }
    let mut limits = bound(cfg);
    limits.collections = records.into_iter().map(|r| r.collection).collect();
    Ok(limits)
}

pub fn mcp_enabled(deps: &SharedDeps) -> bool {
    load_mcp_config(&deps.data_dir).map(|cfg|cfg.enabled).unwrap_or(false)
}

fn bound(cfg: McpConfig) -> LimitsSnap {
    let cfg = cfg.normalized();
    let default_timeout_ms = cfg.default_timeout_ms;
    LimitsSnap {
        enabled: cfg.enabled,
        allowed_envs: cfg.allowed_env_ids,
        allowed_requests: cfg.allowed_request_ids,
        collections: vec![],
        default_timeout_ms,
        max_timeout_ms: default_timeout_ms,
        max_response_bytes: cfg.max_response_bytes,
        extra_headers: cfg.extra_redacted_headers,
    }
}

pub struct CallFail {
    pub code: WireErrorCode,
    pub message: String,
    fault_kind: &'static str,
}

impl CallFail {
    pub fn new(code: WireErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fault_kind: "other",
        }
    }
}

pub struct CallCtx<'a> {
    pub deps: &'a SharedDeps,
    pub hub: &'a AgentHub,
    pub snap: &'a LimitsSnap,
    pub token: &'a str,
    pub client: &'a str,
    pub session_id: Uuid,
    pub timeout_ms: u64,
}

/// Validate `timeout_ms` before any slot is reserved. `None` uses the default.
pub fn send_timeout(snap: &LimitsSnap, timeout_ms: Option<u64>) -> Result<u64, CallFail> {
    match timeout_ms {
        None => Ok(snap.default_timeout_ms),
        Some(ms) if (1..=snap.max_timeout_ms).contains(&ms) => Ok(ms),
        Some(_) => Err(CallFail::new(
            WireErrorCode::InvalidArgument,
            format!("timeout_ms must be from 1 to {}", snap.max_timeout_ms),
        )),
    }
}

pub async fn execute(ctx: CallCtx<'_>, call: CallRequest) -> Result<Value, CallFail> {
    if !ctx.snap.enabled {
        return Err(CallFail::new(WireErrorCode::Disabled, "MCP is off"));
    }
    match call {
        CallRequest::ListRequests {} => Ok(list_requests(&ctx)),
        CallRequest::GetRequest { request_id } => get_request(&ctx, request_id),
        CallRequest::DescribeMethod { request_id, env } => {
            with_deadline(&ctx, describe(&ctx, request_id, env)).await
        }
        CallRequest::SendRequest(params) => send(&ctx, params).await,
        CallRequest::Catalog { .. } => unreachable!("catalog calls use the transactional dispatcher"),
    }
}

fn list_requests(ctx: &CallCtx<'_>) -> Value {
    let mut requests = Vec::new();
    for collection in &ctx.snap.collections {
        walk_requests(&collection.items, collection, ctx.snap, &mut requests);
    }
    let environments: Vec<Value> = ctx
        .deps
        .envs
        .list()
        .into_iter()
        .filter(|env| ctx.snap.allowed_envs.contains(&environment_id(&env.name)))
        .map(|env| {
            json!({
                "id": environment_id(&env.name).to_string(),
                "name": env.name,
                "variable_keys": env.variables.keys().cloned().collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "requests": requests,
        "environments": environments,
        "limits": ctx.snap.wire(),
    })
}

fn walk_requests(items: &[Item], collection: &Collection, snap: &LimitsSnap, out: &mut Vec<Value>) {
    for item in items {
        match item {
            Item::Folder(folder) => walk_requests(&folder.items, collection, snap, out),
            Item::Request(request) if snap.allowed_requests.contains(&request.id.0) => {
                out.push(request_summary(collection, request));
            }
            Item::Request(_) => {}
        }
    }
}

fn request_summary(collection: &Collection, request: &SavedRequest) -> Value {
    let (protocol, target, method) = target_of(&request.template);
    json!({
        "id": request.id.0.to_string(),
        "collection_id": collection.id.0.to_string(),
        "collection": collection.name,
        "name": request.name,
        "protocol": protocol,
        "target": target,
        "method": method,
    })
}

fn target_of(template: &RequestTemplate) -> (&'static str, String, String) {
    match template {
        RequestTemplate::Grpc(template) => (
            "grpc",
            display_target(&template.address_template),
            format!("/{}/{}", template.service, template.method),
        ),
        RequestTemplate::Http(template) => (
            "http",
            display_target(&template.url_template),
            http_method(template.method).to_string(),
        ),
    }
}

fn get_request(ctx: &CallCtx<'_>, request_id: Uuid) -> Result<Value, CallFail> {
    let (collection, request) = require_request(ctx, request_id)?;
    let summary = request_summary(&collection, &request);
    let (body, query, headers) = match &request.template {
        RequestTemplate::Grpc(template) => (
            json!({"kind": "json", "text": template.body_template}),
            Vec::new(),
            rows(&template.metadata, true, &ctx.snap.extra_headers),
        ),
        RequestTemplate::Http(template) => (
            http_body(&template.body),
            rows(&template.query, false, &[]),
            rows(&template.headers, true, &ctx.snap.extra_headers),
        ),
    };
    let mut value = summary;
    value["body_template"] = body;
    value["query"] = Value::Array(query);
    value["headers"] = Value::Array(headers);
    value["auth_kind"] = json!(saved_auth_kind(&request.template));
    Ok(value)
}

async fn describe(
    ctx: &CallCtx<'_>,
    request_id: Uuid,
    env: Option<Uuid>,
) -> Result<Value, CallFail> {
    let (collection, request) = require_request(ctx, request_id)?;
    let RequestTemplate::Grpc(template) = &request.template else {
        return Err(CallFail::new(
            WireErrorCode::InvalidArgument,
            "describe_method applies to gRPC requests",
        ));
    };
    let active = match env {
        Some(id) => Some(require_env(ctx, id)?),
        None => None,
    };
    let answer = ctx
        .deps
        .contract_read
        .read(
            &ContractProbe {
                address_template: template.address_template.clone(),
                tls_override: template.tls_override,
            },
            Some(&collection),
            active.as_ref(),
            ContractQuery {
                service: template.service.clone(),
                method: template.method.clone(),
                refresh: false,
            },
        )
        .await
        .map_err(|err| map_core(err, ctx))?;
    let flags = method_entry(&answer.bundle.catalog, &template.service, &template.method)
        .ok_or_else(|| {
            CallFail::new(
                WireErrorCode::InvalidArgument,
                "method is not in the contract",
            )
        })?;
    let input = answer.bundle.input_schema.as_ref().ok_or_else(|| {
        CallFail::new(
            WireErrorCode::InvalidArgument,
            "method is not in the contract",
        )
    })?;
    let output = answer.bundle.output_schema.as_ref().ok_or_else(|| {
        CallFail::new(
            WireErrorCode::InvalidArgument,
            "method is not in the contract",
        )
    })?;
    Ok(json!({
        "service": template.service,
        "method": template.method,
        "client_streaming": flags.client_streaming,
        "server_streaming": flags.server_streaming,
        "input_schema": schema_value(input),
        "output_schema": schema_value(output),
        "skeleton": answer.bundle.skeleton,
    }))
}

async fn with_deadline<T>(
    ctx: &CallCtx<'_>,
    work: impl std::future::Future<Output = Result<T, CallFail>>,
) -> Result<T, CallFail> {
    tokio::time::timeout(std::time::Duration::from_millis(ctx.timeout_ms), work)
        .await
        .map_err(|_| {
            map_core(
                CoreError::DeadlineExceeded {
                    timeout_ms: ctx.timeout_ms,
                },
                ctx,
            )
        })?
}

async fn send(ctx: &CallCtx<'_>, params: SendParams) -> Result<Value, CallFail> {
    let (collection, request) = require_request(ctx, params.request_id)?;
    let env = require_env(ctx, params.env)?;
    let started_at = now_ms();
    let started = Instant::now();
    let secrets = secrets_of(ctx, &request.template, &collection);
    let origin = Some(origin(&collection, &request));
    let overrides = overrides_of(&params);
    let result = with_deadline(
        ctx,
        send_once(
            ctx,
            &params,
            &request.template,
            &collection,
            &env,
            &overrides,
            started,
        ),
    )
    .await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let (reply, call) = match result {
        Ok((wire, call)) => (Ok(wire), call),
        // Rejected arguments aren't send attempts. Cancelling drops this
        // future, matching GUI unary sends that never record a cancellation.
        Err(err)
            if matches!(
                err.code,
                WireErrorCode::InvalidArgument | WireErrorCode::InvalidOverride
            ) =>
        {
            return Err(err)
        }
        Err(err) => {
            let fault = CallFault {
                kind: err.fault_kind.into(),
                message: err.message.clone(),
            };
            let call = match request.template {
                RequestTemplate::Grpc(request) => RecordedCall::Grpc {
                    request,
                    outcome: CallOutcome::UnaryFault { fault },
                },
                RequestTemplate::Http(request) => RecordedCall::Http {
                    request,
                    outcome: HttpOutcome::Fault { fault },
                },
            };
            (Err(err), call)
        }
    };
    let record = CallRecord {
        id: CallId(Uuid::new_v4()),
        started_at_ms: started_at,
        origin,
        elapsed_ms,
        call,
        literals: None,
        source: agent_source(ctx),
    }
    .with_overrides(overrides);
    record_send(ctx, &secrets, record);
    reply
}

async fn send_once(
    ctx: &CallCtx<'_>,
    params: &SendParams,
    template: &RequestTemplate,
    collection: &Collection,
    env: &Environment,
    overrides: &SendOverrides,
    started: Instant,
) -> Result<(Value, RecordedCall), CallFail> {
    match template {
        RequestTemplate::Grpc(template) => {
            let answer = ctx
                .deps
                .contract_read
                .read(
                    &ContractProbe {
                        address_template: template.address_template.clone(),
                        tls_override: template.tls_override,
                    },
                    Some(collection),
                    Some(env),
                    ContractQuery {
                        service: template.service.clone(),
                        method: template.method.clone(),
                        refresh: false,
                    },
                )
                .await
                .map_err(|err| map_core(err, ctx))?;
            let flags = method_entry(&answer.bundle.catalog, &template.service, &template.method)
                .ok_or_else(|| {
                CallFail::new(
                    WireErrorCode::InvalidArgument,
                    "method is not in the contract",
                )
            })?;
            if flags.client_streaming || flags.server_streaming {
                return Err(CallFail::new(
                    WireErrorCode::InvalidArgument,
                    "streaming methods are not sent by the agent",
                ));
            }
            let report = ctx
                .deps
                .sender
                .send(
                    template,
                    Some(collection),
                    Some(env),
                    CallOptions {
                        max_decode_bytes: GRPC_MAX_DECODE,
                        max_encode_bytes: usize::MAX,
                        phase_timeout: None,
                    },
                    overrides,
                )
                .await
                .map_err(|err| map_core(err, ctx))?;
            let elapsed = started.elapsed().as_millis() as u64;
            let wire = grpc_report(
                &report,
                params,
                template,
                env,
                elapsed,
                ctx.timeout_ms,
                ctx.snap,
            );
            let outcome = report.outcome;
            let call = RecordedCall::Grpc {
                request: template.clone(),
                outcome: CallOutcome::Unary {
                    status: CallStatus {
                        code: outcome.status_code,
                        message: outcome.status_message,
                        trailers: outcome.trailing_metadata.into_iter().collect(),
                    },
                    response: match outcome.response_json {
                        Some(json) => RecordedBody::Inline { json },
                        None => RecordedBody::Absent,
                    },
                },
            };
            Ok((wire, call))
        }
        RequestTemplate::Http(template) => {
            let report = ctx
                .deps
                .sender
                .send_http(
                    template,
                    Some(collection),
                    Some(env),
                    HttpCallOptions {
                        max_body_bytes: ctx.snap.max_response_bytes,
                        on_exceed: OnExceed::KeepPrefix,
                    },
                    overrides,
                )
                .await
                .map_err(|err| map_core(err, ctx))?;
            let elapsed = started.elapsed().as_millis() as u64;
            let wire = http_report(
                &report,
                params,
                template,
                env,
                elapsed,
                ctx.timeout_ms,
                ctx.snap,
            );
            let call = RecordedCall::Http {
                request: template.clone(),
                outcome: HttpOutcome::Response {
                    response: report.response,
                },
            };
            Ok((wire, call))
        }
    }
}

fn record_send(ctx: &CallCtx<'_>, secrets: &[String], record: CallRecord) {
    match ctx.deps.history.append(record) {
        Ok(page) => ctx.hub.history_changed(page.revision),
        Err(err) => ctx
            .hub
            .history_failed(redact_diagnostic(&err.to_string(), secrets)),
    }
}

fn agent_source(ctx: &CallCtx<'_>) -> RequestSource {
    RequestSource::Agent {
        client: ctx.client.to_string(),
        session_id: ctx.session_id,
    }
}

fn origin(collection: &Collection, request: &SavedRequest) -> CallOrigin {
    CallOrigin {
        collection_id: collection.id,
        request_id: request.id,
    }
}

fn overrides_of(params: &SendParams) -> SendOverrides {
    SendOverrides {
        body: params.body_override.clone(),
        query: params.query_override.clone(),
    }
}

fn grpc_report(
    report: &handshaker_core::send::SendReport,
    params: &SendParams,
    template: &handshaker_core::collections::GrpcTemplate,
    env: &Environment,
    elapsed_ms: u64,
    timeout_ms: u64,
    snap: &LimitsSnap,
) -> Value {
    let mut headers: Vec<WireHeader> = report
        .outcome
        .trailing_metadata
        .iter()
        .map(|(name, value)| WireHeader {
            name: name.clone(),
            value: redact_header_value(name, value, &snap.extra_headers),
        })
        .collect();
    headers.sort_by(|a, b| a.name.cmp(&b.name));
    let body = match &report.outcome.response_json {
        None => BodyOut::Empty {},
        Some(text) => truncate_cap(text, snap.max_response_bytes),
    };
    serde_json::to_value(SendReport {
        request_id: params.request_id,
        env_id: params.env,
        env_name: env.name.clone(),
        executed: ExecutedRequest {
            protocol: WireProtocol::Grpc,
            method: format!("/{}/{}", template.service, template.method),
            target: display_target(&template.address_template),
            query_keys: Vec::new(),
            auth_kind: picked_auth(&report.auth_used).into(),
            tls_used: report.tls_used,
            overrides_applied: applied(params),
            timeout_ms,
        },
        status: ResponseStatus {
            protocol: WireProtocol::Grpc,
            code: report.outcome.status_code,
            message: report.outcome.status_message.clone(),
        },
        headers,
        body,
        elapsed_ms,
    })
    .unwrap_or(Value::Null)
}

fn http_report(
    report: &handshaker_core::send::HttpSendReport,
    params: &SendParams,
    template: &handshaker_core::collections::HttpTemplate,
    env: &Environment,
    elapsed_ms: u64,
    timeout_ms: u64,
    snap: &LimitsSnap,
) -> Value {
    serde_json::to_value(SendReport {
        request_id: params.request_id,
        env_id: params.env,
        env_name: env.name.clone(),
        executed: ExecutedRequest {
            protocol: WireProtocol::Http,
            method: http_method(template.method).into(),
            target: display_target(&template.url_template),
            query_keys: query_keys(template, params.query_override.as_deref()),
            auth_kind: picked_auth(&report.auth_used).into(),
            tls_used: report.tls_used,
            overrides_applied: applied(params),
            timeout_ms,
        },
        status: ResponseStatus {
            protocol: WireProtocol::Http,
            code: i32::from(report.response.status),
            message: report.response.reason.clone(),
        },
        headers: report
            .response
            .headers
            .iter()
            .map(|header| WireHeader {
                name: header.name.clone(),
                value: redact_header_value(&header.name, &header.value, &snap.extra_headers),
            })
            .collect(),
        body: http_body_out(&report.response, snap.max_response_bytes),
        elapsed_ms,
    })
    .unwrap_or(Value::Null)
}

fn applied(params: &SendParams) -> AppliedOverrides {
    AppliedOverrides {
        body: params.body_override.is_some(),
        query: params.query_override.is_some(),
    }
}

fn query_keys(
    template: &handshaker_core::collections::HttpTemplate,
    over: Option<&[QueryRow]>,
) -> Vec<String> {
    match over {
        Some(rows) => rows.iter().map(|row| row.key.clone()).collect(),
        None => template
            .query
            .iter()
            .filter(|row| row.enabled)
            .map(|row| row.key.clone())
            .collect(),
    }
}

fn http_body_out(response: &HttpResponse, max_bytes: usize) -> BodyOut {
    match &response.body {
        ResponseBody::Empty => BodyOut::Empty {},
        ResponseBody::Binary => BodyOut::Binary {
            bytes: match response.truncation {
                Some(cut) => cut.total_bytes,
                None => Some(response.size_bytes),
            },
        },
        ResponseBody::Omitted | ResponseBody::TooLarge { .. } => BodyOut::NotRead {
            reason: NotReadReason::ReadCap,
            read_bytes: Some(response.size_bytes),
        },
        ResponseBody::Json { text } | ResponseBody::Text { text } => {
            if let Some(truncation) = response.truncation {
                BodyOut::Truncated {
                    shown_bytes: text.len() as u64,
                    text: text.clone(),
                    total_bytes: truncation.total_bytes,
                }
            } else {
                truncate_cap(text, max_bytes)
            }
        }
    }
}

fn truncate_cap(text: &str, max_bytes: usize) -> BodyOut {
    let cut = handshaker_core::agent::redact::truncate_text(text, max_bytes);
    if cut.truncated {
        BodyOut::Truncated {
            shown_bytes: cut.text.len() as u64,
            text: cut.text,
            total_bytes: Some(cut.total_bytes),
        }
    } else {
        BodyOut::Complete {
            text: cut.text,
            bytes: cut.total_bytes,
        }
    }
}

fn require_request(ctx: &CallCtx<'_>, id: Uuid) -> Result<(Collection, SavedRequest), CallFail> {
    if !ctx.snap.allowed_requests.contains(&id) {
        return Err(CallFail::new(
            WireErrorCode::NotAllowed,
            "This request has no current MCP execution approval. Catalog edits never grant execution. Check list_requests for approved IDs.",
        ));
    }
    find_request(ctx.snap, id)
        .ok_or_else(|| CallFail::new(WireErrorCode::NotFound, "Request was not found"))
}

fn require_env(ctx: &CallCtx<'_>, id: Uuid) -> Result<Environment, CallFail> {
    if !ctx.snap.allowed_envs.contains(&id) {
        return Err(CallFail::new(
            WireErrorCode::NotAllowed,
            "This environment has no current MCP execution approval. Check list_requests for approved environments.",
        ));
    }
    find_env(ctx.deps, id)
        .ok_or_else(|| CallFail::new(WireErrorCode::NotFound, "Environment was not found"))
}

fn find_request(snap: &LimitsSnap, id: Uuid) -> Option<(Collection, SavedRequest)> {
    let item_id = ItemId(id);
    for collection in &snap.collections {
        let found = match find_item(&collection.items, item_id) {
            Some(Item::Request(request)) => Some(request.clone()),
            _ => None,
        };
        if let Some(request) = found {
            return Some((collection.clone(), request));
        }
    }
    None
}

fn find_env(deps: &SharedDeps, id: Uuid) -> Option<Environment> {
    deps.envs
        .list()
        .into_iter()
        .find(|env| environment_id(&env.name) == id)
}

fn method_entry<'a>(
    catalog: &'a ServiceCatalog,
    service: &str,
    method: &str,
) -> Option<&'a handshaker_core::grpc::MethodEntry> {
    catalog
        .services
        .iter()
        .find(|entry| entry.full_name == service)
        .and_then(|entry| entry.methods.iter().find(|item| item.name == method))
}

fn schema_value(schema: &MessageSchema) -> Value {
    json!({
        "root": schema.root,
        "messages": schema.messages.iter().map(message_value).collect::<Vec<_>>(),
        "enums": schema.enums.iter().map(enum_value).collect::<Vec<_>>(),
    })
}

fn message_value(message: &MessageNode) -> Value {
    json!({
        "full_name": message.full_name,
        "fields": message.fields.iter().map(field_value).collect::<Vec<_>>(),
    })
}

fn field_value(field: &FieldNode) -> Value {
    json!({
        "proto_name": field.proto_name,
        "json_name": field.json_name,
        "number": field.number,
        "type_label": field.type_label,
        "value_kind": value_kind(&field.value_kind),
        "repeated": field.repeated,
        "optional": field.optional,
        "message_type": field.message_type,
        "enum_type": field.enum_type,
        "oneof_group": field.oneof_group,
    })
}

fn enum_value(enum_node: &EnumNode) -> Value {
    json!({
        "full_name": enum_node.full_name,
        "values": enum_node.values.iter().map(|value| json!({
            "name": value.name,
            "number": value.number,
        })).collect::<Vec<_>>(),
    })
}

fn value_kind(kind: &FieldValueKind) -> &'static str {
    match kind {
        FieldValueKind::Scalar => "scalar",
        FieldValueKind::Message => "message",
        FieldValueKind::Enum => "enum",
        FieldValueKind::Map => "map",
    }
}

fn http_body(body: &handshaker_core::http::HttpBody) -> Value {
    match body {
        handshaker_core::http::HttpBody::None => json!({"kind": "none"}),
        handshaker_core::http::HttpBody::Json { text } => json!({"kind": "json", "text": text}),
        handshaker_core::http::HttpBody::Text { text } => json!({"kind": "text", "text": text}),
        handshaker_core::http::HttpBody::Form { fields } => json!({
            "kind": "form",
            "fields": fields.iter().map(|row| json!({
                "key": row.key,
                "value": row.value,
                "enabled": row.enabled,
            })).collect::<Vec<_>>(),
        }),
    }
}

fn rows(rows: &[MetadataRow], redact: bool, extra: &[String]) -> Vec<Value> {
    rows.iter()
        .map(|row| {
            let value = if redact {
                redact_header_value(&row.key, &row.value, extra)
            } else {
                row.value.clone()
            };
            json!({"key": row.key, "value": value, "enabled": row.enabled})
        })
        .collect()
}

fn saved_auth_kind(template: &RequestTemplate) -> &'static str {
    match template {
        RequestTemplate::Grpc(template) => match &template.auth {
            SavedAuthConfig::None => "inherit",
            other => saved_kind(other),
        },
        RequestTemplate::Http(template) => match &template.auth {
            RequestAuth::Inherit => "inherit",
            RequestAuth::Override(SavedAuthConfig::None) => "none",
            RequestAuth::Override(other) => saved_kind(other),
        },
    }
}

fn picked_auth(auth: &Option<SavedAuthConfig>) -> &'static str {
    match auth {
        None | Some(SavedAuthConfig::None) => "none",
        Some(other) => saved_kind(other),
    }
}

fn saved_kind(auth: &SavedAuthConfig) -> &'static str {
    match auth {
        SavedAuthConfig::None | SavedAuthConfig::Off => "none",
        SavedAuthConfig::Basic(_) => "basic",
        SavedAuthConfig::EnvVar(_) => "env_var",
        SavedAuthConfig::OAuth2ClientCredentials(_) => "oauth2_client_credentials",
    }
}

fn http_method(method: handshaker_core::http::HttpMethod) -> &'static str {
    match method {
        handshaker_core::http::HttpMethod::Get => "GET",
        handshaker_core::http::HttpMethod::Post => "POST",
        handshaker_core::http::HttpMethod::Put => "PUT",
        handshaker_core::http::HttpMethod::Patch => "PATCH",
        handshaker_core::http::HttpMethod::Delete => "DELETE",
        handshaker_core::http::HttpMethod::Head => "HEAD",
        handshaker_core::http::HttpMethod::Options => "OPTIONS",
    }
}

pub fn display_target(raw: &str) -> String {
    let no_fragment = raw.split('#').next().unwrap_or(raw);
    let no_query = no_fragment.split('?').next().unwrap_or(no_fragment);
    let Some(scheme) = no_query.find("://") else {
        return no_query.to_string();
    };
    let rest = &no_query[scheme + 3..];
    match rest.find('@') {
        Some(at) if !rest[..at].contains('/') => {
            format!("{}{}", &no_query[..scheme + 3], &rest[at + 1..])
        }
        _ => no_query.to_string(),
    }
}

fn secrets_of(
    ctx: &CallCtx<'_>,
    template: &RequestTemplate,
    collection: &Collection,
) -> Vec<String> {
    let mut secrets = vec![ctx.token.to_string()];
    push_secret(&mut secrets, Some(&collection.auth));
    let saved = match template {
        RequestTemplate::Grpc(template) => Some(&template.auth),
        RequestTemplate::Http(template) => match &template.auth {
            RequestAuth::Override(cfg) => Some(cfg),
            RequestAuth::Inherit => None,
        },
    };
    push_secret(&mut secrets, saved);
    secrets
}

fn push_secret(secrets: &mut Vec<String>, auth: Option<&SavedAuthConfig>) {
    let secret = match auth {
        Some(SavedAuthConfig::Basic(cfg)) => &cfg.password,
        Some(SavedAuthConfig::OAuth2ClientCredentials(cfg)) => &cfg.client_secret,
        _ => return,
    };
    if secret.len() >= 6 {
        secrets.push(secret.clone());
    }
}

fn map_core(err: CoreError, ctx: &CallCtx<'_>) -> CallFail {
    let secrets = vec![ctx.token.to_string()];
    use handshaker_core::grpc::{classify_connect_error, ConnectKind};
    let fault_kind = match &err {
        CoreError::DeadlineExceeded { .. } => "timeout",
        CoreError::Auth(_) => "auth",
        CoreError::EncodeRequest(_) => "encode",
        CoreError::DecodeResponse(_) => "decode",
        CoreError::Transport(message) => match classify_connect_error(message) {
            ConnectKind::Refused => "refused",
            ConnectKind::Tls => "tls",
            ConnectKind::Dns => "dns",
            ConnectKind::Other => "other",
        },
        _ => "other",
    };
    let (code, message) = match err {
        CoreError::DeadlineExceeded { .. } => {
            (WireErrorCode::DeadlineExceeded, "Deadline exceeded".into())
        }
        CoreError::InvalidOverride(message) => (WireErrorCode::InvalidOverride, message),
        // The identity provider's error_description may echo resolved credentials.
        CoreError::Auth(_) => (WireErrorCode::Execution, "Authentication failed".into()),
        CoreError::Persistence(message) => (WireErrorCode::Storage, message),
        other => (WireErrorCode::Execution, other.to_string()),
    };
    CallFail {
        code,
        message: redact_diagnostic(&message, &secrets),
        fault_kind,
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}
