//! The application returns final wire values. The proxy never reconstructs a
//! report or reads the profile stores in order to answer a tool call.
use std::{path::PathBuf, sync::Arc};

use handshaker_core::agent_wire::{
    CallRequest, ClientInfo, SendParams, SendReport, WireError, WireErrorCode as Code,
};
use handshaker_core::catalog::schema::{DEFINITIONS, READS, TOOLS};
use rmcp::{
    handler::server::common::schema_for_type,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, DiscoverResult,
        Implementation, InitializeRequestParams, InitializeResult, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
    },
    service::RequestContext,
    ErrorData, RoleServer, ServerHandler,
};
use schemars::JsonSchema;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    client::{error, Client},
    output::{DescribeMethod, GetRequest, ListRequests},
};

const INSTRUCTIONS: &str = "\
Open Handshaker. Use list_collections for catalog work without sending. Use a fresh operation_id per write. For execution call list_requests first. Use the returned request_id and env UUIDs. \
Inspect the template with get_request. For gRPC, call describe_method before send_request. \
Overrides are literal replacements. HTTP and gRPC error statuses are successful tool results. \
Do not retry a refused call or repeat a send whose outcome is unknown.";

#[derive(JsonSchema, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {}

#[derive(JsonSchema, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    /// UUID from list_requests
    request_id: Uuid,
}

#[derive(JsonSchema, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DescribeArgs {
    /// UUID from list_requests
    request_id: Uuid,
    /// Environment UUID for resolving the address. Omit to use collection variables alone.
    env: Option<Uuid>,
}

fn tools() -> Vec<Tool> {
    let local = ToolAnnotations::new().read_only(true).open_world(false);
    let mut tools = vec![
        Tool::new(
            "list_requests",
            "List allowed requests, environment IDs, variable names and current limits. No variable values.",
            schema_for_type::<ListArgs>(),
        )
        .with_title("List allowed requests")
        .with_annotations(local.clone())
        .with_output_schema::<ListRequests>(),
        Tool::new(
            "get_request",
            "Read an allowed saved request template, including body, query, redacted headers and auth kind.",
            schema_for_type::<IdArgs>(),
        )
        .with_title("Get request")
        .with_annotations(local)
        .with_output_schema::<GetRequest>(),
        Tool::new(
            "describe_method",
            "Read gRPC input and output schemas, streaming flags and a JSON example. May use server reflection.",
            schema_for_type::<DescribeArgs>(),
        )
        .with_title("Describe gRPC method")
        .with_annotations(ToolAnnotations::new().read_only(true).open_world(true))
        .with_output_schema::<DescribeMethod>(),
        Tool::new(
            "send_request",
            "Send one allowed HTTP or unary gRPC request. Replace the whole body with json, text, form or none. gRPC accepts json only. query_override replaces all HTTP query rows and [] clears them. Overrides are literal.",
            schema_for_type::<SendParams>(),
        )
        .with_title("Send request")
        .with_annotations(
            ToolAnnotations::new()
                .read_only(false)
                .destructive(true)
                .idempotent(false)
                .open_world(true),
        )
        .with_output_schema::<SendReport>(),
    ];
    for name in TOOLS {
        let d = &DEFINITIONS[name];
        let read = READS.contains(&name);
        let mut annotations = ToolAnnotations::new().read_only(read).open_world(false);
        if !read {
            annotations = annotations
                .destructive(name != "create_collection")
                .idempotent(false);
        }
        tools.push(
            Tool::new(
                name,
                d.description.clone(),
                Arc::new(d.input.as_object().unwrap().clone()),
            )
            .with_title(d.title.clone())
            .with_annotations(annotations),
        );
    }
    tools
}

fn failure(err: WireError) -> Result<CallToolResponse, ErrorData> {
    match err.code {
        Code::ConfigCorrupt | Code::Storage | Code::Internal => Err(ErrorData::internal_error(
            err.message,
            Some(json!({"code":err.code})),
        )),
        _ => Ok(CallToolResult::error(vec![ContentBlock::text(json!(err).to_string())]).into()),
    }
}

// Decode only after selecting a known tool. Do not expose raw serde errors,
// which may contain a value supplied by the caller.
fn decode(request: CallToolRequestParams) -> Result<CallRequest, WireError> {
    let args = Value::Object(request.arguments.unwrap_or_default());
    let invalid = |_| {
        error(
            Code::InvalidArgument,
            "Invalid tool arguments. Check the schema and UUIDs from list_requests.",
        )
    };
    match request.name.as_ref() {
        "list_requests" => {
            let ListArgs {} = serde_json::from_value(args).map_err(invalid)?;
            Ok(CallRequest::ListRequests {})
        }
        "get_request" => {
            let IdArgs { request_id } = serde_json::from_value(args).map_err(invalid)?;
            Ok(CallRequest::GetRequest { request_id })
        }
        "describe_method" => {
            let DescribeArgs { request_id, env } = serde_json::from_value(args).map_err(invalid)?;
            Ok(CallRequest::DescribeMethod { request_id, env })
        }
        "send_request" => {
            let params: SendParams = serde_json::from_value(args).map_err(invalid)?;
            if matches!(params.timeout_ms, Some(0 | 300_001..)) {
                return Err(error(
                    Code::InvalidArgument,
                    "Use a positive timeout_ms up to max_timeout_ms from list_requests.",
                ));
            }
            Ok(CallRequest::SendRequest(params))
        }
        name => {
            handshaker_core::catalog::schema::validate(name, &args)?;
            Ok(CallRequest::Catalog {
                tool: name.into(),
                arguments: args,
            })
        }
    }
}

#[derive(Clone)]
pub struct HandshakerServer {
    client: Arc<Client>,
    tools: Arc<Vec<Tool>>,
}

impl HandshakerServer {
    pub fn production(dir: PathBuf) -> Self {
        Self {
            client: Arc::new(Client::new(dir)),
            tools: Arc::new(tools()),
        }
    }

    fn connect(&self, info: Option<Implementation>) {
        let client = match info {
            Some(info) => ClientInfo {
                name: info.name,
                version: Some(info.version),
            },
            None => ClientInfo {
                name: "MCP client".into(),
                version: None,
            },
        };
        self.client.start(client);
    }
}

impl ServerHandler for HandshakerServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("handshaker-mcp", env!("CARGO_PKG_VERSION"))
                    .with_title("Handshaker MCP"),
            )
            .with_instructions(INSTRUCTIONS)
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        let result = self.negotiate_initialize(&request)?;
        self.connect(Some(request.client_info.clone()));
        context.peer.set_peer_info(request);
        Ok(result)
    }

    async fn discover(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<DiscoverResult, ErrorData> {
        self.connect(context.client_info());
        Ok(DiscoverResult::from_server_info(
            self.supported_protocol_versions().into_owned(),
            self.get_info(),
        ))
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.connect(context.client_info());
        Ok(ListToolsResult::with_all_items(self.tools.as_ref().clone()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|tool| tool.name == name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.connect(context.client_info());
        if !self.tools.iter().any(|tool| tool.name == request.name) {
            return Err(ErrorData::invalid_params("Unknown tool", None));
        }
        let call = match decode(request) {
            Ok(call) => call,
            Err(err) => return failure(err),
        };
        tokio::select! {
            biased;
            _ = context.ct.cancelled() => failure(error(Code::Cancelled, "Call cancelled.")),
            result = self.client.call(call) => match result {
                Ok(reply) => Ok(CallToolResult::structured(reply).into()),
                Err(err) => failure(err),
            }
        }
    }
}
