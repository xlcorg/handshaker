//! Structured tool results. Schemas come from these types via `schemars`.

use handshaker_core::auth::{RequestAuth, SavedAuthConfig};
use handshaker_core::collections::{
    Collection, GrpcTemplate, HttpTemplate, MetadataRow, RequestTemplate, SavedRequest,
};
use handshaker_core::grpc::{
    EnumNode, FieldNode, FieldValueKind, MessageNode, MessageSchema, UnaryOutcome,
};
use handshaker_core::history::{
    CallOutcome, CallRecord, HttpOutcome, RecordedBody, RecordedCall, RecordedMessage,
    StreamTermination,
};
use handshaker_core::http::{HttpMethod, HttpResponse, ResponseBody};
use handshaker_core::send::{HttpSendReport, SendReport};
use schemars::JsonSchema;
use serde::Serialize;

use handshaker_core::agent::redact::{redact_header_value, truncate_text, Truncated};

fn method_name(method: HttpMethod) -> &'static str {
    match method {
        HttpMethod::Get => "GET",
        HttpMethod::Post => "POST",
        HttpMethod::Put => "PUT",
        HttpMethod::Patch => "PATCH",
        HttpMethod::Delete => "DELETE",
        HttpMethod::Head => "HEAD",
        HttpMethod::Options => "OPTIONS",
    }
}

fn auth_kind_saved(auth: &SavedAuthConfig) -> &'static str {
    match auth {
        SavedAuthConfig::None => "none",
        SavedAuthConfig::EnvVar(_) => "env_var",
        SavedAuthConfig::OAuth2ClientCredentials(_) => "oauth2_client_credentials",
    }
}

pub fn auth_kind(template: &RequestTemplate) -> &'static str {
    match template {
        // A stored gRPC `none` means inherit the collection auth.
        RequestTemplate::Grpc(template) => match &template.auth {
            SavedAuthConfig::None => "inherit",
            other => auth_kind_saved(other),
        },
        RequestTemplate::Http(template) => match &template.auth {
            RequestAuth::Inherit => "inherit",
            RequestAuth::Override(SavedAuthConfig::None) => "none",
            RequestAuth::Override(other) => auth_kind_saved(other),
        },
    }
}

fn target_and_method(template: &RequestTemplate) -> (String, String) {
    match template {
        RequestTemplate::Grpc(template) => (
            template.address_template.clone(),
            format!("{}/{}", template.service, template.method),
        ),
        RequestTemplate::Http(template) => (
            template.url_template.clone(),
            method_name(template.method).to_string(),
        ),
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RequestSummary {
    pub id: String,
    pub collection_id: String,
    pub collection: String,
    pub name: String,
    pub protocol: String,
    pub target: String,
    pub method: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EnvironmentSummary {
    pub id: String,
    pub name: String,
    /// Key names only. Values never leave the process.
    pub variable_keys: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ListRequests {
    pub requests: Vec<RequestSummary>,
    pub environments: Vec<EnvironmentSummary>,
}

pub fn request_summary(collection: &Collection, request: &SavedRequest) -> RequestSummary {
    let (target, method) = target_and_method(&request.template);
    let protocol = match &request.template {
        RequestTemplate::Grpc(_) => "grpc",
        RequestTemplate::Http(_) => "http",
    };
    RequestSummary {
        id: request.id.0.to_string(),
        collection_id: collection.id.0.to_string(),
        collection: collection.name.clone(),
        name: request.name.clone(),
        protocol: protocol.to_string(),
        target,
        method,
    }
}

pub fn environment_summary(name: &str, id: uuid::Uuid, keys: Vec<String>) -> EnvironmentSummary {
    EnvironmentSummary {
        id: id.to_string(),
        name: name.to_string(),
        variable_keys: keys,
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TemplateRow {
    pub key: String,
    pub value: String,
    pub enabled: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct GetRequest {
    pub id: String,
    pub collection_id: String,
    pub collection: String,
    pub name: String,
    pub protocol: String,
    pub target: String,
    pub method: String,
    pub body_kind: String,
    pub body_template: String,
    pub query: Vec<TemplateRow>,
    pub headers: Vec<TemplateRow>,
    pub auth_kind: String,
}

fn rows(rows: &[MetadataRow], redact: bool, extra: &[String]) -> Vec<TemplateRow> {
    rows.iter()
        .map(|row| TemplateRow {
            key: row.key.clone(),
            value: if redact {
                redact_header_value(&row.key, &row.value, extra)
            } else {
                row.value.clone()
            },
            enabled: row.enabled,
        })
        .collect()
}

pub fn get_request(
    collection: &Collection,
    request: &SavedRequest,
    extra: &[String],
) -> GetRequest {
    let summary = request_summary(collection, request);
    let (body_kind, body_template, query, headers) = match &request.template {
        RequestTemplate::Grpc(template) => (
            "json".to_string(),
            template.body_template.clone(),
            Vec::new(),
            rows(&template.metadata, true, extra),
        ),
        RequestTemplate::Http(template) => {
            let (kind, body) = http_body_template(&template.body);
            (
                kind,
                body,
                rows(&template.query, false, extra),
                rows(&template.headers, true, extra),
            )
        }
    };
    GetRequest {
        id: summary.id,
        collection_id: summary.collection_id,
        collection: summary.collection,
        name: summary.name,
        protocol: summary.protocol,
        target: summary.target,
        method: summary.method,
        body_kind,
        body_template,
        query,
        headers,
        auth_kind: auth_kind(&request.template).to_string(),
    }
}

fn http_body_template(body: &handshaker_core::http::HttpBody) -> (String, String) {
    match body {
        handshaker_core::http::HttpBody::None => ("none".into(), String::new()),
        handshaker_core::http::HttpBody::Json { text } => ("json".into(), text.clone()),
        handshaker_core::http::HttpBody::Text { text } => ("text".into(), text.clone()),
        handshaker_core::http::HttpBody::Form { fields } => {
            let fields: Vec<_> = fields
                .iter()
                .map(|row| {
                    serde_json::json!({
                        "key": row.key,
                        "value": row.value,
                        "enabled": row.enabled,
                    })
                })
                .collect();
            ("form".into(), serde_json::Value::Array(fields).to_string())
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FieldOut {
    pub json_name: String,
    pub proto_name: String,
    pub type_label: String,
    pub value_kind: String,
    pub repeated: bool,
    pub message_type: Option<String>,
    pub enum_type: Option<String>,
    pub oneof_group: Option<String>,
    pub number: u32,
    pub optional: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MessageOut {
    pub full_name: String,
    pub fields: Vec<FieldOut>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EnumValueOut {
    pub name: String,
    pub number: i32,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EnumOut {
    pub full_name: String,
    pub values: Vec<EnumValueOut>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SchemaOut {
    pub root: String,
    pub messages: Vec<MessageOut>,
    pub enums: Vec<EnumOut>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[schemars(rename = "DescribeMethod")]
pub struct DescribeMethod {
    pub service: String,
    pub method: String,
    pub client_streaming: bool,
    pub server_streaming: bool,
    pub input_schema: SchemaOut,
    pub output_schema: SchemaOut,
    pub skeleton: Option<String>,
}

fn value_kind(kind: &FieldValueKind) -> &'static str {
    match kind {
        FieldValueKind::Scalar => "scalar",
        FieldValueKind::Message => "message",
        FieldValueKind::Enum => "enum",
        FieldValueKind::Map => "map",
    }
}

fn field_out(field: &FieldNode) -> FieldOut {
    FieldOut {
        json_name: field.json_name.clone(),
        proto_name: field.proto_name.clone(),
        type_label: field.type_label.clone(),
        value_kind: value_kind(&field.value_kind).to_string(),
        repeated: field.repeated,
        message_type: field.message_type.clone(),
        enum_type: field.enum_type.clone(),
        oneof_group: field.oneof_group.clone(),
        number: field.number,
        optional: field.optional,
    }
}

fn message_out(message: &MessageNode) -> MessageOut {
    MessageOut {
        full_name: message.full_name.clone(),
        fields: message.fields.iter().map(field_out).collect(),
    }
}

fn enum_out(enum_node: &EnumNode) -> EnumOut {
    EnumOut {
        full_name: enum_node.full_name.clone(),
        values: enum_node
            .values
            .iter()
            .map(|value| EnumValueOut {
                name: value.name.clone(),
                number: value.number,
            })
            .collect(),
    }
}

pub fn schema_out(schema: &MessageSchema) -> SchemaOut {
    SchemaOut {
        root: schema.root.clone(),
        messages: schema.messages.iter().map(message_out).collect(),
        enums: schema.enums.iter().map(enum_out).collect(),
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct HeaderOut {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[schemars(rename = "SendReport")]
pub struct SendReportOut {
    pub protocol: String,
    pub status_code: i64,
    pub status_message: String,
    pub headers: Vec<HeaderOut>,
    pub body: String,
    pub truncated: bool,
    pub total_bytes: u64,
    pub elapsed_ms: u64,
    pub tls_used: Option<bool>,
}

fn headers_from_pairs(
    headers: impl IntoIterator<Item = (String, String)>,
    extra: &[String],
) -> Vec<HeaderOut> {
    let mut rows: Vec<_> = headers.into_iter().collect();
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rows.into_iter()
        .map(|(name, value)| HeaderOut {
            value: redact_header_value(&name, &value, extra),
            name,
        })
        .collect()
}

fn apply_truncation(
    text: &str,
    already_truncated: bool,
    known_total: u64,
    max_bytes: usize,
) -> Truncated {
    if already_truncated {
        return Truncated {
            text: String::new(),
            truncated: true,
            total_bytes: known_total,
        };
    }
    truncate_text(text, max_bytes)
}

fn http_response_text(response: &HttpResponse) -> (String, bool, u64) {
    match &response.body {
        ResponseBody::Empty => (String::new(), false, 0),
        ResponseBody::Json { text } | ResponseBody::Text { text } => {
            (text.clone(), false, text.len() as u64)
        }
        ResponseBody::Binary | ResponseBody::TooLarge { .. } | ResponseBody::Omitted => {
            (String::new(), true, response.size_bytes)
        }
    }
}

pub fn grpc_send_report(report: &SendReport, max_bytes: usize, extra: &[String]) -> SendReportOut {
    let UnaryOutcome {
        status_code,
        status_message,
        response_json,
        trailing_metadata,
        elapsed_ms,
        ..
    } = &report.outcome;
    let text = response_json.clone().unwrap_or_default();
    let body = truncate_text(&text, max_bytes);
    let headers = headers_from_pairs(
        trailing_metadata
            .iter()
            .map(|(k, v)| (k.clone(), v.clone())),
        extra,
    );
    SendReportOut {
        protocol: "grpc".into(),
        status_code: i64::from(*status_code),
        status_message: status_message.clone(),
        headers,
        body: body.text,
        truncated: body.truncated,
        total_bytes: body.total_bytes,
        elapsed_ms: *elapsed_ms,
        tls_used: Some(report.tls_used),
    }
}

pub fn http_send_report(
    report: &HttpSendReport,
    max_bytes: usize,
    extra: &[String],
) -> SendReportOut {
    let (text, already, total) = http_response_text(&report.response);
    let body = apply_truncation(&text, already, total, max_bytes);
    let headers = report
        .response
        .headers
        .iter()
        .map(|header| HeaderOut {
            name: header.name.clone(),
            value: redact_header_value(&header.name, &header.value, extra),
        })
        .collect();
    SendReportOut {
        protocol: "http".into(),
        status_code: i64::from(report.response.status),
        status_message: report.response.reason.clone(),
        headers,
        body: body.text,
        truncated: body.truncated,
        total_bytes: body.total_bytes,
        elapsed_ms: report.response.elapsed_ms,
        tls_used: None,
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct HistoryHeader {
    /// `request` for the saved template, `response` for what the server sent back.
    pub source: String,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct HistoryRecord {
    pub id: String,
    pub request_id: String,
    pub collection_id: String,
    pub started_at_ms: f64,
    pub elapsed_ms: u64,
    pub protocol: String,
    pub target: String,
    pub method: String,
    pub status_code: Option<i64>,
    pub status_message: String,
    pub headers: Vec<HistoryHeader>,
    pub body: String,
    pub truncated: bool,
    pub total_bytes: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct HistoryPage {
    pub records: Vec<HistoryRecord>,
}

fn template_headers(template: &RequestTemplate, extra: &[String]) -> Vec<HistoryHeader> {
    let rows = match template {
        RequestTemplate::Grpc(GrpcTemplate { metadata, .. }) => metadata,
        RequestTemplate::Http(HttpTemplate { headers, .. }) => headers,
    };
    rows.iter()
        .filter(|row| row.enabled)
        .map(|row| HistoryHeader {
            source: "request".into(),
            name: row.key.clone(),
            value: redact_header_value(&row.key, &row.value, extra),
        })
        .collect()
}

fn response_headers(
    headers: impl IntoIterator<Item = (String, String)>,
    extra: &[String],
) -> Vec<HistoryHeader> {
    let mut rows: Vec<_> = headers.into_iter().collect();
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rows.into_iter()
        .map(|(name, value)| HistoryHeader {
            source: "response".into(),
            value: redact_header_value(&name, &value, extra),
            name,
        })
        .collect()
}

fn recorded_text(body: &RecordedBody) -> (String, bool, u64) {
    match body {
        RecordedBody::Absent => (String::new(), false, 0),
        RecordedBody::Inline { json } => (json.clone(), false, json.len() as u64),
        RecordedBody::Omitted { size_bytes } => (String::new(), true, *size_bytes),
    }
}

fn stream_text(messages: &[RecordedMessage]) -> String {
    messages
        .iter()
        .filter_map(|message| {
            message.json.clone().or_else(|| {
                if message.preview.is_empty() {
                    None
                } else {
                    Some(message.preview.clone())
                }
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn history_record(
    record: &CallRecord,
    max_bytes: usize,
    extra: &[String],
) -> Option<HistoryRecord> {
    let origin = record.origin?;
    let (
        protocol,
        target,
        method,
        template,
        status_code,
        status_message,
        response_pairs,
        body_text,
        body_truncated,
        body_total,
    ) = match &record.call {
        RecordedCall::Grpc { request, outcome } => {
            let (target, method) = target_and_method(&RequestTemplate::Grpc(request.clone()));
            let view = grpc_outcome(outcome);
            (
                "grpc",
                target,
                method,
                RequestTemplate::Grpc(request.clone()),
                view.status_code,
                view.status_message,
                view.headers,
                view.text,
                view.truncated,
                view.total_bytes,
            )
        }
        RecordedCall::Http { request, outcome } => {
            let (target, method) = target_and_method(&RequestTemplate::Http(request.clone()));
            let view = http_outcome(outcome);
            (
                "http",
                target,
                method,
                RequestTemplate::Http(request.clone()),
                view.status_code,
                view.status_message,
                view.headers,
                view.text,
                view.truncated,
                view.total_bytes,
            )
        }
    };
    let body = apply_truncation(&body_text, body_truncated, body_total, max_bytes);
    let mut headers = template_headers(&template, extra);
    headers.extend(response_headers(response_pairs, extra));
    Some(HistoryRecord {
        id: record.id.0.to_string(),
        request_id: origin.request_id.0.to_string(),
        collection_id: origin.collection_id.0.to_string(),
        started_at_ms: record.started_at_ms,
        elapsed_ms: record.elapsed_ms,
        protocol: protocol.to_string(),
        target,
        method,
        status_code,
        status_message,
        headers,
        body: body.text,
        truncated: body.truncated,
        total_bytes: body.total_bytes,
    })
}

struct OutcomeView {
    status_code: Option<i64>,
    status_message: String,
    headers: Vec<(String, String)>,
    text: String,
    truncated: bool,
    total_bytes: u64,
}

fn outcome_view(
    status_code: Option<i64>,
    status_message: impl Into<String>,
    headers: Vec<(String, String)>,
    text: impl Into<String>,
    truncated: bool,
    total_bytes: u64,
) -> OutcomeView {
    OutcomeView {
        status_code,
        status_message: status_message.into(),
        headers,
        text: text.into(),
        truncated,
        total_bytes,
    }
}

fn grpc_outcome(outcome: &CallOutcome) -> OutcomeView {
    match outcome {
        CallOutcome::Unary { status, response } => {
            let (text, truncated, total) = recorded_text(response);
            outcome_view(
                Some(i64::from(status.code)),
                status.message.clone(),
                status
                    .trailers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                text,
                truncated,
                total,
            )
        }
        CallOutcome::UnaryFault { fault } => outcome_view(
            None,
            format!("{}: {}", fault.kind, fault.message),
            Vec::new(),
            String::new(),
            false,
            0,
        ),
        CallOutcome::Stream {
            headers,
            messages,
            end,
            ..
        } => {
            let header_pairs: Vec<(String, String)> = headers
                .as_ref()
                .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            let text = stream_text(messages);
            let (code, message, truncated) = match end {
                StreamTermination::Status { status } => {
                    (Some(i64::from(status.code)), status.message.clone(), false)
                }
                StreamTermination::Fault { fault } => {
                    (None, format!("{}: {}", fault.kind, fault.message), false)
                }
                StreamTermination::Cancelled => (None, "cancelled".into(), false),
            };
            let trailers: Vec<(String, String)> = match end {
                StreamTermination::Status { status } => status
                    .trailers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                _ => Vec::new(),
            };
            let mut all = header_pairs;
            all.extend(trailers);
            let total = text.len() as u64;
            outcome_view(code, message, all, text, truncated, total)
        }
        CallOutcome::StreamRefused { fault, .. } => outcome_view(
            None,
            format!("{}: {}", fault.kind, fault.message),
            Vec::new(),
            String::new(),
            false,
            0,
        ),
    }
}

fn http_outcome(outcome: &HttpOutcome) -> OutcomeView {
    match outcome {
        HttpOutcome::Response { response } => {
            let (text, truncated, total) = http_response_text(response);
            let headers = response
                .headers
                .iter()
                .map(|header| (header.name.clone(), header.value.clone()))
                .collect();
            outcome_view(
                Some(i64::from(response.status)),
                response.reason.clone(),
                headers,
                text,
                truncated,
                total,
            )
        }
        HttpOutcome::Fault { fault } => outcome_view(
            None,
            format!("{}: {}", fault.kind, fault.message),
            Vec::new(),
            String::new(),
            false,
            0,
        ),
    }
}
