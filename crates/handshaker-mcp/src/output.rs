//! Output schemas for the discovery response. Values are built by the app.
use handshaker_core::agent_wire::Limits;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, JsonSchema)]
pub struct RequestSummary {
    pub id: Uuid,
    pub collection_id: Uuid,
    pub collection: String,
    pub name: String,
    pub protocol: handshaker_core::agent_wire::WireProtocol,
    pub target: String,
    pub method: String,
}

#[derive(Serialize, JsonSchema)]
pub struct EnvironmentSummary {
    pub id: Uuid,
    pub name: String,
    /// Key names only. Values never leave the process.
    pub variable_keys: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct ListRequests {
    pub requests: Vec<RequestSummary>,
    pub environments: Vec<EnvironmentSummary>,
    pub limits: Limits,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct TemplateRow {
    pub key: String,
    pub value: String,
    pub enabled: bool,
}

#[derive(Serialize, JsonSchema)]
pub struct GetRequest {
    pub id: Uuid,
    pub collection_id: Uuid,
    pub collection: String,
    pub name: String,
    pub protocol: handshaker_core::agent_wire::WireProtocol,
    pub target: String,
    pub method: String,
    pub body_template: TemplateBody,
    pub query: Vec<TemplateRow>,
    pub headers: Vec<TemplateRow>,
    pub auth_kind: String,
}

#[derive(Serialize, JsonSchema)]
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

#[derive(Serialize, JsonSchema)]
pub struct MessageOut {
    pub full_name: String,
    pub fields: Vec<FieldOut>,
}

#[derive(Serialize, JsonSchema)]
pub struct EnumValueOut {
    pub name: String,
    pub number: i32,
}

#[derive(Serialize, JsonSchema)]
pub struct EnumOut {
    pub full_name: String,
    pub values: Vec<EnumValueOut>,
}

#[derive(Serialize, JsonSchema)]
pub struct SchemaOut {
    pub root: String,
    pub messages: Vec<MessageOut>,
    pub enums: Vec<EnumOut>,
}

#[derive(Serialize, JsonSchema)]
pub struct DescribeMethod {
    pub service: String,
    pub method: String,
    pub client_streaming: bool,
    pub server_streaming: bool,
    pub input_schema: SchemaOut,
    pub output_schema: SchemaOut,
    pub skeleton: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TemplateBody {
    Json { text: String },
    Text { text: String },
    Form { fields: Vec<TemplateRow> },
    None {},
}
