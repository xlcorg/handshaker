//! Serde frames for Handshaker Agent IPC v1 (`docs/agent-ipc-v1.md`).
//!
//! One JSON object, UTF-8, no specta. Field names and tags match the spec.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Proxy → app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientFrame {
    Hello(Hello),
    Call(Call),
    Cancel { id: u64 },
    Ping {},
    Bye {},
}

/// App → proxy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerFrame {
    Welcome(Welcome),
    Rejected(Rejected),
    Reply(Reply),
    Pong {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub protocol: u32,
    pub token: String,
    pub client: ClientInfo,
    pub mcp_pid: u32,
    pub mcp_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientInfo {
    pub name: String,
    /// `null` when the client has no version.
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    pub protocol: u32,
    pub session_id: Uuid,
    pub app_version: String,
    pub data_dir: String,
    pub limits: Limits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rejected {
    pub error: WireError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub id: u64,
    pub call: CallRequest,
}

/// Tool name plus the arguments MCP would pass. Extra fields are rejected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallRequest {
    ListRequests {},
    GetRequest {
        request_id: Uuid,
    },
    DescribeMethod {
        request_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<Uuid>,
    },
    SendRequest(SendParams),
    /// Available only after a v2 handshake. Validate the named tool on both sides.
    Catalog { tool: String, arguments: serde_json::Value },
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendParams {
    /// UUID from list_requests
    pub request_id: Uuid,
    /// Environment UUID from list_requests
    pub env: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_override: Option<BodyOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_override: Option<Vec<QueryRow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Milliseconds from 1 through the current max_timeout_ms in list_requests.
    #[cfg_attr(feature = "agent-schema", schemars(range(min = 1, max = 300000)))]
    pub timeout_ms: Option<u64>,
}

/// A whole-body replacement. No string shorthand: a JSON string does not deserialize.
#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BodyOverride {
    Json { text: String },
    Text { text: String },
    Form { fields: Vec<QueryRow> },
    None {},
}

/// One query or form row in an override. Order is the wire order.
#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryRow {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub id: u64,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Ok { reply: serde_json::Value },
    Err { error: WireError },
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub default_timeout_ms: u64,
    pub max_timeout_ms: u64,
    pub max_response_bytes: u64,
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendReport {
    pub request_id: Uuid,
    pub env_id: Uuid,
    pub env_name: String,
    pub executed: ExecutedRequest,
    pub status: ResponseStatus,
    pub headers: Vec<WireHeader>,
    pub body: BodyOut,
    pub elapsed_ms: u64,
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutedRequest {
    pub protocol: WireProtocol,
    pub method: String,
    pub target: String,
    pub query_keys: Vec<String>,
    pub auth_kind: String,
    pub tls_used: bool,
    pub overrides_applied: AppliedOverrides,
    pub timeout_ms: u64,
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireProtocol {
    Http,
    Grpc,
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedOverrides {
    pub body: bool,
    pub query: bool,
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseStatus {
    pub protocol: WireProtocol,
    /// HTTP status or numeric gRPC status.
    pub code: i32,
    pub message: String,
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHeader {
    pub name: String,
    pub value: String,
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum BodyOut {
    Empty {},
    Complete {
        text: String,
        bytes: u64,
    },
    Truncated {
        text: String,
        shown_bytes: u64,
        total_bytes: Option<u64>,
    },
    Binary {
        bytes: Option<u64>,
    },
    NotRead {
        reason: NotReadReason,
        read_bytes: Option<u64>,
    },
}

#[cfg_attr(feature = "agent-schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotReadReason {
    ReadCap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireError {
    pub code: WireErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub field_path: Option<String>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub next_action: Option<String>,
}

impl WireError {
    pub fn new(code: WireErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), reason: None, field_path: None, next_action: None }
    }
}

/// Stable `code` strings. The serde name is the PascalCase token from the spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireErrorCode {
    Disabled,
    NotAllowed,
    NotFound,
    InvalidArgument,
    InvalidOverride,
    Execution,
    DeadlineExceeded,
    Cancelled,
    Busy,
    Unauthorized,
    ProtocolMismatch,
    FrameTooLarge,
    ResultTooLarge,
    AppNotRunning,
    ConnectionLost,
    Conflict,
    ConfigCorrupt,
    Storage,
    Internal,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<T>(json: &str) -> T
    where
        T: for<'de> Deserialize<'de> + Serialize + PartialEq + std::fmt::Debug,
    {
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        let parsed: T = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        parsed
    }

    #[test]
    fn spec_examples_round_trip() {
        let json_body =
            round_trip::<BodyOverride>(r#"{"kind":"json","text":"{\"title\":\"{{literal}}\"}"}"#);
        assert_eq!(
            json_body,
            BodyOverride::Json {
                text: r#"{"title":"{{literal}}"}"#.into()
            }
        );

        let text = round_trip::<BodyOverride>(r#"{"kind":"text","text":"готово"}"#);
        assert_eq!(
            text,
            BodyOverride::Text {
                text: "готово".into()
            }
        );

        let form =
            round_trip::<BodyOverride>(r#"{"kind":"form","fields":[{"key":"page","value":"1"}]}"#);
        assert_eq!(
            form,
            BodyOverride::Form {
                fields: vec![QueryRow {
                    key: "page".into(),
                    value: "1".into()
                }]
            }
        );

        assert_eq!(
            round_trip::<BodyOverride>(r#"{"kind":"none"}"#),
            BodyOverride::None {}
        );

        let report = round_trip::<SendReport>(
            r#"{
              "request_id": "00000000-0000-4000-8000-000000000001",
              "env_id": "00000000-0000-4000-8000-000000000002",
              "env_name": "dev",
              "executed": {
                "protocol": "http", "method": "POST", "target": "https://example.test/items",
                "query_keys": [], "auth_kind": "none", "tls_used": true,
                "overrides_applied": {"body": true, "query": false}, "timeout_ms": 15000
              },
              "status": {"protocol": "http", "code": 201, "message": "Created"},
              "headers": [{"name": "content-type", "value": "application/json"}],
              "body": {"state": "complete", "text": "{}", "bytes": 2},
              "elapsed_ms": 24
            }"#,
        );
        assert!(report.executed.tls_used);
        assert_eq!(report.status.code, 201);
        assert_eq!(
            report.body,
            BodyOut::Complete {
                text: "{}".into(),
                bytes: 2
            }
        );

        let call = round_trip::<ClientFrame>(
            r#"{"frame":"call","id":7,"call":{"method":"list_requests"}}"#,
        );
        assert_eq!(
            call,
            ClientFrame::Call(Call {
                id: 7,
                call: CallRequest::ListRequests {}
            })
        );

        let reply = round_trip::<ServerFrame>(
            r#"{"frame":"reply","id":7,"outcome":{"status":"ok","reply":{"requests":[],"environments":[],"limits":{"default_timeout_ms":15000,"max_timeout_ms":15000,"max_response_bytes":65536}}}}"#,
        );
        let ServerFrame::Reply(reply) = reply else {
            panic!("reply frame")
        };
        assert_eq!(reply.id, 7);
        let Outcome::Ok { reply } = reply.outcome else {
            panic!("ok outcome")
        };
        assert!(reply["requests"].as_array().unwrap().is_empty());
        assert_eq!(reply["limits"]["max_response_bytes"], 65536);
    }

    #[test]
    fn string_shorthand_and_unknown_fields_are_rejected() {
        assert!(serde_json::from_str::<BodyOverride>(r#""hello""#).is_err());
        assert!(serde_json::from_str::<BodyOverride>(r#"{"text":"hi"}"#).is_err());
        assert!(serde_json::from_str::<BodyOverride>(
            r#"{"kind":"form","fields":[{"key":"a","value":"b","enabled":true}]}"#
        )
        .is_err());
        assert!(
            serde_json::from_str::<QueryRow>(r#"{"key":"a","value":"b","enabled":true}"#).is_err()
        );
        assert!(serde_json::from_str::<CallRequest>(
            r#"{"method":"get_request","request_id":"00000000-0000-4000-8000-000000000001","nope":1}"#
        )
        .is_err());
        assert!(serde_json::from_str::<BodyOverride>(r#"{"kind":"none","text":"payload"}"#).is_err());
        assert!(
            serde_json::from_str::<CallRequest>(r#"{"method":"list_requests","env":"dev"}"#).is_err()
        );
        assert!(serde_json::from_str::<ClientFrame>(r#"{"frame":"ping","extra":1}"#).is_err());
        assert!(serde_json::from_str::<ClientFrame>(r#"{"frame":"bye","extra":1}"#).is_err());
        assert!(serde_json::from_str::<ServerFrame>(r#"{"frame":"pong","extra":1}"#).is_err());
        assert!(serde_json::from_str::<BodyOut>(r#"{"state":"empty","text":"x"}"#).is_err());
    }

    #[test]
    fn every_frame_and_body_state_round_trips() {
        let id = Uuid::from_u128(0x4000_8000);
        round_trip::<ClientFrame>(
            r#"{"frame":"hello","protocol":1,"token":"t","client":{"name":"cursor","version":null},"mcp_pid":12,"mcp_version":"0.4.0"}"#,
        );
        let welcome = format!(
            r#"{{"frame":"welcome","protocol":1,"session_id":"{id}","app_version":"0.4.0","data_dir":"/tmp/p","limits":{{"default_timeout_ms":15000,"max_timeout_ms":15000,"max_response_bytes":65536}}}}"#
        );
        round_trip::<ServerFrame>(&welcome);
        round_trip::<ServerFrame>(
            r#"{"frame":"rejected","error":{"code":"Unauthorized","message":"bad token"}}"#,
        );
        round_trip::<ClientFrame>(r#"{"frame":"cancel","id":7}"#);
        round_trip::<ClientFrame>(r#"{"frame":"ping"}"#);
        round_trip::<ClientFrame>(r#"{"frame":"bye"}"#);
        round_trip::<ServerFrame>(r#"{"frame":"pong"}"#);
        round_trip::<ServerFrame>(
            r#"{"frame":"reply","id":3,"outcome":{"status":"err","error":{"code":"InvalidOverride","message":"kind"}}}"#,
        );

        let bodies = [
            r#"{"state":"empty"}"#,
            r#"{"state":"complete","text":"{}","bytes":2}"#,
            r#"{"state":"truncated","text":"ab","shown_bytes":2,"total_bytes":null}"#,
            r#"{"state":"binary","bytes":null}"#,
            r#"{"state":"not_read","reason":"read_cap","read_bytes":null}"#,
        ];
        for json in bodies {
            round_trip::<BodyOut>(json);
        }

        for code in [
            "Disabled",
            "NotAllowed",
            "NotFound",
            "InvalidArgument",
            "InvalidOverride",
            "Execution",
            "DeadlineExceeded",
            "Cancelled",
            "Busy",
            "Unauthorized",
            "ProtocolMismatch",
            "FrameTooLarge",
            "ResultTooLarge",
            "AppNotRunning",
            "ConnectionLost",
            "ConfigCorrupt",
            "Storage",
            "Internal",
        ] {
            let parsed: WireErrorCode =
                serde_json::from_value(serde_json::Value::String(code.into())).unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), code);
        }
    }

    #[test]
    fn send_params_keep_override_order_and_omit_absent_options() {
        let params = SendParams {
            request_id: Uuid::nil(),
            env: Uuid::from_u128(1),
            body_override: None,
            query_override: Some(vec![
                QueryRow {
                    key: "b".into(),
                    value: "{{name}}".into(),
                },
                QueryRow {
                    key: "b".into(),
                    value: "2".into(),
                },
            ]),
            timeout_ms: None,
        };
        let json = serde_json::to_value(&params).unwrap();
        assert!(json.get("body_override").is_none());
        assert!(json.get("timeout_ms").is_none());
        assert_eq!(json["query_override"][0]["value"], "{{name}}");
        assert_eq!(json["query_override"][1]["key"], "b");
        let back: SendParams = serde_json::from_value(json).unwrap();
        assert_eq!(back, params);

        let bare =
            r#"{"method":"describe_method","request_id":"00000000-0000-4000-8000-000000000001"}"#;
        let CallRequest::DescribeMethod { env, .. } = serde_json::from_str(bare).unwrap() else {
            panic!("describe");
        };
        assert_eq!(env, None);
    }
}
