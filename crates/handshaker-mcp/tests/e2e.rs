//! The compiled `handshaker-mcp` binary, spoken to over stdio, against a local HTTP server.

mod common;

use common::{
    collection, config, env, request, row, write_collection, write_config, write_environments,
};
use handshaker_core::auth::RequestAuth;
use handshaker_core::collections::{HttpTemplate, RequestTemplate};
use handshaker_core::http::{HttpBody, HttpMethod};
use handshaker_core::mcp::environment_id;
use handshaker_mcp::fingerprint;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::child_process::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::json;
use uuid::Uuid;
use wiremock::matchers::{body_bytes, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn stdio_binary_lists_gets_and_sends_against_local_http() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    let body = "0123456789HELLO";
    Mock::given(method("POST"))
        .and(path("/v1/echo"))
        .and(query_param("page", "2"))
        .and(header("authorization", "Bearer header-secret"))
        .and(body_bytes(br#"{"n":2}"#.as_slice()))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/plain")
                .insert_header("x-trace", "from-server")
                .insert_header("authorization", "Bearer response-secret")
                .insert_header("set-cookie", "sid=cookie-secret")
                .set_body_string(body),
        )
        .mount(&server)
        .await;

    let request_id = Uuid::from_u128(0xA1);
    let env_id = environment_id("prod");
    write_environments(dir.path(), &[env("prod", &[("token", "env-secret-value")])]);
    write_collection(
        dir.path(),
        &collection(
            Uuid::from_u128(0xC1),
            "payments",
            vec![request(
                request_id,
                "Echo",
                RequestTemplate::Http(HttpTemplate {
                    method: HttpMethod::Post,
                    url_template: format!("{}/v1/echo", server.uri()),
                    query: vec![row("page", "1")],
                    headers: vec![
                        row("Authorization", "Bearer header-secret"),
                        row("x-trace", "keep-me"),
                    ],
                    body: HttpBody::Json {
                        text: r#"{"n":1}"#.into(),
                    },
                    auth: RequestAuth::Inherit,
                }),
            )],
        ),
    );
    write_config(
        dir.path(),
        &config(true, &[env_id], &[request_id], 15_000, 8),
    );
    let before = fingerprint(dir.path());

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_handshaker-mcp"));
    command.arg("--data-dir").arg(dir.path()).kill_on_drop(true);
    let transport = TokioChildProcess::new(command).expect("spawn handshaker-mcp");
    let mut client = ().serve(transport).await.expect("mcp handshake");

    let info = client.peer_info().expect("server info");
    let server_info = info.server_info.as_ref().expect("serverInfo");
    assert_eq!(server_info.name, "handshaker-mcp");
    assert_eq!(server_info.title.as_deref(), Some("Handshaker MCP"));
    assert_eq!(server_info.version, env!("CARGO_PKG_VERSION"));
    assert!(info
        .instructions
        .as_deref()
        .is_some_and(|text| text.contains("list_requests") && text.contains("isError")));
    assert!(info.capabilities.tools.is_some());

    let tools = client.list_tools(None).await.unwrap();
    let names: std::collections::BTreeSet<_> = tools
        .tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    assert_eq!(
        names,
        [
            "describe_method",
            "get_history",
            "get_request",
            "list_requests",
            "send_request"
        ]
        .into_iter()
        .map(str::to_string)
        .collect()
    );

    let listed = call(&client, "list_requests", json!({})).await;
    assert_eq!(listed["requests"][0]["name"], "Echo");
    assert_eq!(listed["requests"][0]["protocol"], "http");
    assert_eq!(listed["environments"][0]["id"], env_id.to_string());
    assert_eq!(listed["environments"][0]["variable_keys"], json!(["token"]));
    assert!(!listed.to_string().contains("env-secret-value"));

    let got = call(&client, "get_request", json!({"request_id": request_id})).await;
    assert_eq!(got["method"], "POST");
    assert_eq!(got["body_template"], r#"{"n":1}"#);
    assert!(got["headers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|header| header["key"] == "Authorization" && header["value"] == "***"));
    assert!(!got.to_string().contains("header-secret"));

    let sent = call(
        &client,
        "send_request",
        json!({
            "request_id": request_id,
            "env": env_id,
            "body_override": r#"{"n":2}"#,
            "query_override": [{"key": "page", "value": "2"}],
        }),
    )
    .await;
    assert_eq!(sent["status_code"], 200);
    assert_eq!(sent["body"], "01234567");
    assert_eq!(sent["truncated"], true);
    assert_eq!(sent["total_bytes"], body.len());
    let headers = sent["headers"].as_array().unwrap();
    assert!(headers
        .iter()
        .any(|header| header["name"] == "authorization" && header["value"] == "***"));
    assert!(headers
        .iter()
        .any(|header| header["name"] == "set-cookie" && header["value"] == "***"));
    assert!(headers
        .iter()
        .any(|header| header["name"] == "x-trace" && header["value"] == "from-server"));
    let rendered = sent.to_string();
    for secret in [
        "env-secret-value",
        "header-secret",
        "response-secret",
        "cookie-secret",
    ] {
        assert!(!rendered.contains(secret), "{secret} leaked in {rendered}");
    }

    assert_eq!(fingerprint(dir.path()), before);
    client.close().await.expect("close mcp client");
}

async fn call(
    client: &rmcp::service::RunningService<rmcp::service::RoleClient, ()>,
    name: &str,
    args: serde_json::Value,
) -> serde_json::Value {
    let params = CallToolRequestParams::new(name.to_string())
        .with_arguments(args.as_object().unwrap().clone());
    let result = client
        .call_tool(params)
        .await
        .unwrap_or_else(|err| panic!("{name} failed: {err}"));
    assert!(result.is_error != Some(true), "{name} error: {result:?}");
    result.structured_content.expect("structured content")
}
