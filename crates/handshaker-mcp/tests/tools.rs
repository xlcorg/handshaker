//! Tool behavior over rmcp's in-memory transport and core's fake transports.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{
    call, collection, config, connect, connect_discovered, env, json_text, request, row, server,
    write_bundle, write_collection, write_config, write_environments,
};
use handshaker_core::auth::RequestAuth;
use handshaker_core::collections::HttpTemplate;
use handshaker_core::collections::RequestTemplate;
use handshaker_core::grpc::testing::{fixture_cached_contract, FakeTransport};
use handshaker_core::grpc::{ContractCache, ContractKey, InMemoryContractCache, UnaryOutcome};
use handshaker_core::history::{CallId, CallOrigin, CallRecord, HttpOutcome, RecordedCall};
use handshaker_core::http::testing::FakeHttpTransport;
use handshaker_core::http::{
    HeaderRow, HttpBody, HttpCallOptions, HttpMethod, HttpResponse, HttpTransport,
    OutboundHttpRequest, ResponseBody,
};
use handshaker_core::mcp::environment_id;
use handshaker_core::persist::{atomic_write_json, Envelope};
use handshaker_mcp::fingerprint;
use prost_reflect::Value;
use rmcp::model::{CallToolRequestParams, Tool};
use serde_json::json;
use uuid::Uuid;

const REQUEST: u128 = 0xA1;
const OTHER_REQUEST: u128 = 0xA2;
const COLLECTION: u128 = 0xC1;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn http_template(url: &str, body: &str) -> RequestTemplate {
    RequestTemplate::Http(HttpTemplate {
        method: HttpMethod::Post,
        url_template: url.into(),
        query: vec![row("page", "1")],
        headers: vec![
            row("Authorization", "Bearer header-secret"),
            row("x-trace", "keep-me"),
        ],
        body: HttpBody::Json { text: body.into() },
        auth: RequestAuth::Inherit,
    })
}

fn grpc_template(address: &str, body: &str) -> RequestTemplate {
    RequestTemplate::Grpc(handshaker_core::collections::GrpcTemplate {
        address_template: address.into(),
        tls_override: Some(false),
        service: "test.Echo".into(),
        method: "Send".into(),
        body_template: body.into(),
        metadata: vec![
            row("Authorization", "Bearer header-secret"),
            row("x-trace", "keep-me"),
        ],
        auth: handshaker_core::auth::SavedAuthConfig::None,
    })
}

fn seed_cache() -> Arc<InMemoryContractCache> {
    let cache = Arc::new(InMemoryContractCache::new());
    cache.put(
        ContractKey {
            address: "127.0.0.1:1".into(),
            tls: false,
        },
        fixture_cached_contract(),
    );
    cache
}

fn http_response(body: &str) -> HttpResponse {
    HttpResponse {
        status: 200,
        reason: "OK".into(),
        headers: vec![
            HeaderRow {
                name: "Authorization".into(),
                value: "Bearer response-secret".into(),
            },
            HeaderRow {
                name: "Set-Cookie".into(),
                value: "sid=cookie-secret".into(),
            },
            HeaderRow {
                name: "X-Api-Key".into(),
                value: "api-secret".into(),
            },
            HeaderRow {
                name: "Proxy-Authorization".into(),
                value: "proxy-secret".into(),
            },
            HeaderRow {
                name: "X-Custom".into(),
                value: "custom-secret".into(),
            },
            HeaderRow {
                name: "X-Trace".into(),
                value: "from-server".into(),
            },
        ],
        body: ResponseBody::Text { text: body.into() },
        size_bytes: body.len() as u64,
        elapsed_ms: 4,
        truncation: None,
        tls_used: Some(false),
    }
}

fn assert_no_secrets(value: &serde_json::Value) {
    let text = json_text(value);
    for secret in [
        "env-secret-value",
        "collection-secret-value",
        "header-secret",
        "response-secret",
        "cookie-secret",
        "api-secret",
        "proxy-secret",
        "custom-secret",
    ] {
        assert!(!text.contains(secret), "{secret} leaked in {text}");
    }
}

#[tokio::test]
async fn tools_advertise_schemas_and_annotations() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), &config(false, &[], &[], 15_000, 64));
    let session = connect(server(
        dir.path(),
        None,
        Arc::new(FakeTransport::default()),
        FakeHttpTransport::replying([]),
        Arc::new(InMemoryContractCache::new()),
    ))
    .await;
    let listed = session.client.list_tools(None).await.unwrap();
    let names: std::collections::BTreeSet<_> = listed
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
    for tool in &listed.tools {
        assert!(
            tool.output_schema
                .as_ref()
                .and_then(|schema| schema.get("type"))
                .is_some(),
            "{}",
            tool.name
        );
        assert_eq!(
            tool.output_schema.as_ref().unwrap().get("type").unwrap(),
            "object"
        );
    }
    assert_local(
        find(&listed.tools, "list_requests"),
        "List allowed requests",
    );
    assert_local(find(&listed.tools, "get_request"), "Get request");
    assert_local(find(&listed.tools, "get_history"), "Get call history");
    let describe = find(&listed.tools, "describe_method");
    assert_eq!(describe.title.as_deref(), Some("Describe gRPC method"));
    assert_eq!(
        describe
            .annotations
            .as_ref()
            .and_then(|ann| ann.read_only_hint),
        Some(true)
    );
    assert_eq!(
        describe
            .annotations
            .as_ref()
            .and_then(|ann| ann.open_world_hint),
        Some(true)
    );
    let send = find(&listed.tools, "send_request");
    assert_eq!(send.title.as_deref(), Some("Send request"));
    let annotations = send.annotations.as_ref().unwrap();
    assert_eq!(annotations.destructive_hint, Some(true));
    assert_eq!(annotations.open_world_hint, Some(true));
    for name in ["get_request", "describe_method", "send_request"] {
        assert_eq!(
            request_id_description(find(&listed.tools, name)),
            Some("UUID from list_requests"),
            "{name}"
        );
    }
    let properties = send
        .input_schema
        .get("properties")
        .unwrap()
        .as_object()
        .unwrap();
    for allowed in [
        "request_id",
        "env",
        "body_override",
        "query_override",
        "timeout_ms",
    ] {
        assert!(properties.contains_key(allowed), "missing {allowed}");
    }
    for banned in ["target", "method", "headers", "auth", "metadata", "address"] {
        assert!(
            !properties.contains_key(banned),
            "send_request accepts {banned}"
        );
    }
}

fn find<'a>(tools: &'a [Tool], name: &str) -> &'a Tool {
    tools
        .iter()
        .find(|tool| tool.name == name)
        .unwrap_or_else(|| panic!("missing {name}"))
}

fn assert_local(tool: &Tool, title: &str) {
    assert_eq!(tool.title.as_deref(), Some(title), "{}", tool.name);
    let annotations = tool.annotations.as_ref().unwrap();
    assert_eq!(annotations.read_only_hint, Some(true), "{}", tool.name);
    assert_eq!(annotations.open_world_hint, Some(false), "{}", tool.name);
}

fn request_id_description(tool: &Tool) -> Option<&str> {
    tool.input_schema
        .get("properties")?
        .get("request_id")?
        .get("description")?
        .as_str()
}

#[tokio::test]
async fn disabled_config_rejects_every_tool_until_the_file_changes() {
    let dir = tempfile::tempdir().unwrap();
    let request_id = id(REQUEST);
    let env_id = environment_id("prod");
    write_environments(dir.path(), &[env("prod", &[("token", "env-secret-value")])]);
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "payments",
            vec![request(
                request_id,
                "Create",
                http_template("http://example.test/items", "{\"n\":1}"),
            )],
        ),
    );
    write_config(
        dir.path(),
        &config(false, &[env_id], &[request_id], 15_000, 64),
    );
    let session = connect(server(
        dir.path(),
        None,
        Arc::new(FakeTransport::default()),
        FakeHttpTransport::replying([]),
        Arc::new(InMemoryContractCache::new()),
    ))
    .await;

    for (name, args) in [
        ("list_requests", json!({})),
        ("get_request", json!({"request_id": request_id})),
        ("describe_method", json!({"request_id": request_id})),
        (
            "send_request",
            json!({"request_id": request_id, "env": env_id}),
        ),
        ("get_history", json!({})),
    ] {
        let err = call(&session, name, args).await.unwrap_err().expect_tool();
        assert!(
            err.contains("disabled") && err.contains("Settings -> MCP -> Enable MCP"),
            "{name}: {err}"
        );
    }

    write_config(
        dir.path(),
        &config(true, &[env_id], &[request_id], 15_000, 64),
    );
    let listed = call(&session, "list_requests", json!({})).await.unwrap();
    assert_eq!(listed["requests"][0]["name"], "Create");
    assert_eq!(listed["environments"][0]["variable_keys"], json!(["token"]));
    assert_no_secrets(&listed);
}

#[tokio::test]
async fn allowlist_hides_other_requests_and_refuses_them() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = id(REQUEST);
    let hidden = id(OTHER_REQUEST);
    let env_id = environment_id("prod");
    let other_env = environment_id("stage");
    write_environments(
        dir.path(),
        &[
            env("prod", &[("token", "env-secret-value")]),
            env("stage", &[("token", "stage-secret-value")]),
        ],
    );
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "payments",
            vec![
                request(
                    allowed,
                    "Allowed",
                    http_template("http://example.test/items", "{\"n\":1}"),
                ),
                request(
                    hidden,
                    "Hidden",
                    http_template("http://example.test/hidden", "{\"n\":1}"),
                ),
            ],
        ),
    );
    write_config(dir.path(), &config(true, &[env_id], &[allowed], 15_000, 64));
    let http = FakeHttpTransport::replying([Ok(http_response("ok"))]);
    let session = connect(server(
        dir.path(),
        None,
        Arc::new(FakeTransport::default()),
        http.clone(),
        Arc::new(InMemoryContractCache::new()),
    ))
    .await;

    let listed = call(&session, "list_requests", json!({})).await.unwrap();
    assert_eq!(listed["requests"].as_array().unwrap().len(), 1);
    assert_eq!(listed["requests"][0]["id"], allowed.to_string());
    assert_eq!(listed["environments"].as_array().unwrap().len(), 1);
    assert_eq!(listed["environments"][0]["id"], env_id.to_string());
    assert!(!json_text(&listed).contains("stage-secret-value"));
    assert!(!json_text(&listed).contains("Hidden"));

    let hidden_send = call(
        &session,
        "send_request",
        json!({"request_id": hidden, "env": env_id}),
    )
    .await
    .unwrap_err()
    .expect_tool();
    assert!(hidden_send.contains("not allowed"), "{hidden_send}");
    let wrong_env = call(
        &session,
        "send_request",
        json!({"request_id": allowed, "env": other_env}),
    )
    .await
    .unwrap_err()
    .expect_tool();
    assert!(wrong_env.contains("not allowed"), "{wrong_env}");
    assert!(
        http.sent().is_empty(),
        "a refused call must not reach the transport"
    );

    let extra = call(
        &session,
        "send_request",
        json!({"request_id": allowed, "env": env_id, "target": "http://evil.test"}),
    )
    .await
    .unwrap_err()
    .expect_tool();
    assert!(
        extra.contains("target") || extra.contains("unknown field"),
        "{extra}"
    );
    assert!(http.sent().is_empty());
}

#[tokio::test]
async fn http_send_redacts_truncates_and_keeps_saved_target() {
    let dir = tempfile::tempdir().unwrap();
    let request_id = id(REQUEST);
    let env_id = environment_id("prod");
    write_environments(
        dir.path(),
        &[env(
            "prod",
            &[("token", "env-secret-value"), ("host", "localhost")],
        )],
    );
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "payments",
            vec![request(
                request_id,
                "Create",
                http_template("http://example.test/items", "{\"n\":1}"),
            )],
        ),
    );
    write_config(
        dir.path(),
        &config(true, &[env_id], &[request_id], 15_000, 8),
    );
    let body = "0123456789abcdef";
    let http = FakeHttpTransport::replying([Ok(http_response(body))]);
    let session = connect(server(
        dir.path(),
        None,
        Arc::new(FakeTransport::default()),
        http.clone(),
        Arc::new(InMemoryContractCache::new()),
    ))
    .await;

    let before = fingerprint(dir.path());
    let got = call(&session, "get_request", json!({"request_id": request_id}))
        .await
        .unwrap();
    assert_eq!(got["target"], "http://example.test/items");
    assert_eq!(got["method"], "POST");
    assert_eq!(got["auth_kind"], "inherit");
    assert_eq!(got["body_template"], "{\"n\":1}");
    assert_eq!(got["query"][0]["value"], "1");
    let headers = got["headers"].as_array().unwrap();
    assert!(headers
        .iter()
        .any(|header| header["key"] == "Authorization" && header["value"] == "***"));
    assert!(headers
        .iter()
        .any(|header| header["key"] == "x-trace" && header["value"] == "keep-me"));
    assert_no_secrets(&got);

    let sent = call(
        &session,
        "send_request",
        json!({
            "request_id": request_id,
            "env": env_id,
            "body_override": "{\"n\":2}",
            "query_override": [{"key": "page", "value": "9"}],
        }),
    )
    .await
    .unwrap();
    assert_eq!(sent["protocol"], "http");
    assert_eq!(sent["status_code"], 200);
    assert_eq!(sent["body"], "01234567");
    assert_eq!(sent["truncated"], true);
    assert_eq!(sent["total_bytes"], body.len() as u64);
    let sent_headers = sent["headers"].as_array().unwrap();
    for name in [
        "Authorization",
        "Set-Cookie",
        "X-Api-Key",
        "Proxy-Authorization",
        "X-Custom",
    ] {
        assert!(
            sent_headers
                .iter()
                .any(|header| header["name"] == name && header["value"] == "***"),
            "{name} was not redacted in {sent}"
        );
    }
    assert!(sent_headers
        .iter()
        .any(|header| header["name"] == "X-Trace" && header["value"] == "from-server"));
    assert_no_secrets(&sent);
    assert_eq!(fingerprint(dir.path()), before);

    let wire = http.sent();
    assert_eq!(wire.len(), 1);
    assert_eq!(wire[0].method, HttpMethod::Post);
    assert!(
        wire[0].url.starts_with("http://example.test/items"),
        "{}",
        wire[0].url
    );
    assert!(wire[0].url.contains("page=9"), "{}", wire[0].url);
    assert!(!wire[0].url.contains("page=1"), "{}", wire[0].url);
    assert_eq!(
        wire[0].body.as_ref().map(|bytes| bytes.as_ref()),
        Some(br#"{"n":2}"#.as_slice())
    );
    assert_eq!(
        wire[0].header("authorization"),
        Some("Bearer header-secret")
    );
    assert_eq!(wire[0].header("x-trace"), Some("keep-me"));
}

#[tokio::test]
async fn grpc_send_returns_non_ok_status_and_describe_reads_the_contract() {
    let dir = tempfile::tempdir().unwrap();
    let request_id = id(REQUEST);
    let env_id = environment_id("prod");
    write_environments(dir.path(), &[env("prod", &[("token", "env-secret-value")])]);
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "echo",
            vec![request(
                request_id,
                "Send",
                grpc_template("127.0.0.1:1", r#"{"id":"saved"}"#),
            )],
        ),
    );
    write_config(
        dir.path(),
        &config(true, &[env_id], &[request_id], 15_000, 64),
    );
    let grpc = FakeTransport::with_outcome(Ok(UnaryOutcome {
        status_code: 5,
        status_message: "NOT_FOUND".into(),
        response_json: None,
        trailing_metadata: [("authorization".into(), "response-secret".into())].into(),
        status_details: Vec::new(),
        elapsed_ms: 3,
    }));
    let session = connect(server(
        dir.path(),
        None,
        grpc.clone(),
        FakeHttpTransport::replying([]),
        seed_cache(),
    ))
    .await;

    let described = call(
        &session,
        "describe_method",
        json!({"request_id": request_id}),
    )
    .await
    .unwrap();
    assert_eq!(described["service"], "test.Echo");
    assert_eq!(described["method"], "Send");
    assert_eq!(described["input_schema"]["root"], "test.Ping");
    assert_eq!(described["output_schema"]["root"], "test.Pong");
    assert!(described["skeleton"].as_str().unwrap().contains("\"id\""));
    assert_eq!(
        grpc.channel_calls
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );

    let report = call(
        &session,
        "send_request",
        json!({"request_id": request_id, "env": env_id, "body_override": "{\"id\":\"from-agent\"}"}),
    )
    .await
    .unwrap();
    assert_eq!(report["protocol"], "grpc");
    assert_eq!(report["status_code"], 5);
    assert_eq!(report["status_message"], "NOT_FOUND");
    assert_eq!(report["body"], "");
    assert_eq!(report["truncated"], false);
    assert!(report["headers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|header| header["name"] == "authorization" && header["value"] == "***"));
    assert_no_secrets(&report);
    assert_eq!(
        grpc.last_path.lock().await.as_deref(),
        Some("/test.Echo/Send")
    );
    let message = grpc.last_request.lock().await.clone().unwrap();
    match message.get_field_by_name("id").as_deref() {
        Some(Value::String(value)) => assert_eq!(value, "from-agent"),
        other => panic!("id field: {other:?}"),
    }
    let metadata = grpc.last_metadata.lock().await.clone().unwrap();
    assert_eq!(
        metadata.get("Authorization").map(String::as_str),
        Some("Bearer header-secret")
    );
}

#[tokio::test]
async fn resolve_errors_and_timeouts_stay_off_the_wire() {
    let dir = tempfile::tempdir().unwrap();
    let request_id = id(REQUEST);
    let env_id = environment_id("prod");
    write_environments(dir.path(), &[env("prod", &[("token", "env-secret-value")])]);
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "echo",
            vec![request(
                request_id,
                "Send",
                grpc_template("{{missing}}:50051", r#"{"id":"saved"}"#),
            )],
        ),
    );
    write_config(
        dir.path(),
        &config(true, &[env_id], &[request_id], 1_000, 64),
    );
    let grpc = Arc::new(FakeTransport::default());
    let session = connect(server(
        dir.path(),
        None,
        grpc.clone(),
        FakeHttpTransport::replying([]),
        seed_cache(),
    ))
    .await;

    let unresolved = call(
        &session,
        "send_request",
        json!({"request_id": request_id, "env": env_id}),
    )
    .await
    .unwrap_err()
    .expect_tool();
    assert!(unresolved.contains("missing"), "{unresolved}");
    assert_eq!(
        grpc.unary_calls.load(std::sync::atomic::Ordering::Relaxed),
        0
    );

    let too_long = call(
        &session,
        "send_request",
        json!({"request_id": request_id, "env": env_id, "timeout_ms": 50_000}),
    )
    .await
    .unwrap_err()
    .expect_tool();
    assert!(too_long.contains("exceeds"), "{too_long}");
    assert_eq!(
        grpc.unary_calls.load(std::sync::atomic::Ordering::Relaxed),
        0
    );

    // The saved address does not resolve, so swap in a literal one and hang the channel.
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "echo",
            vec![request(
                request_id,
                "Send",
                grpc_template("127.0.0.1:1", r#"{"id":"saved"}"#),
            )],
        ),
    );
    *grpc.channel_delay.lock().await = Some(Duration::from_secs(2));
    *grpc.outcome.lock().await = Some(Ok(UnaryOutcome {
        status_code: 0,
        status_message: "OK".into(),
        response_json: Some("{}".into()),
        trailing_metadata: Default::default(),
        status_details: Vec::new(),
        elapsed_ms: 1,
    }));
    let deadline = call(
        &session,
        "send_request",
        json!({"request_id": request_id, "env": env_id, "timeout_ms": 50}),
    )
    .await
    .unwrap_err()
    .expect_tool();
    assert!(deadline.contains("deadline exceeded"), "{deadline}");
}

#[tokio::test]
async fn http_validation_error_is_returned_and_query_override_is_grpc_only() {
    let dir = tempfile::tempdir().unwrap();
    let http_id = id(REQUEST);
    let grpc_id = id(OTHER_REQUEST);
    let env_id = environment_id("prod");
    write_environments(dir.path(), &[env("prod", &[])]);
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "mixed",
            vec![
                request(http_id, "Bad", http_template("not a url", "{}")),
                request(
                    grpc_id,
                    "Rpc",
                    grpc_template("127.0.0.1:1", r#"{"id":"saved"}"#),
                ),
            ],
        ),
    );
    write_config(
        dir.path(),
        &config(true, &[env_id], &[http_id, grpc_id], 15_000, 64),
    );
    let grpc = Arc::new(FakeTransport::default());
    let session = connect(server(
        dir.path(),
        None,
        grpc.clone(),
        FakeHttpTransport::replying([]),
        seed_cache(),
    ))
    .await;
    let invalid = call(
        &session,
        "send_request",
        json!({"request_id": http_id, "env": env_id}),
    )
    .await
    .unwrap_err()
    .expect_tool();
    assert!(invalid.to_ascii_lowercase().contains("url"), "{invalid}");
    let query = call(
        &session,
        "send_request",
        json!({"request_id": grpc_id, "env": env_id, "query_override": [{"key": "q", "value": "1"}]}),
    )
    .await
    .unwrap_err()
        .expect_tool();
    assert!(query.contains("query_override"), "{query}");
    assert_eq!(
        grpc.unary_calls.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[tokio::test]
async fn history_is_filtered_and_reloaded_with_the_config() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = id(REQUEST);
    let hidden = id(OTHER_REQUEST);
    let env_id = environment_id("prod");
    write_environments(dir.path(), &[env("prod", &[("token", "env-secret-value")])]);
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "payments",
            vec![request(
                allowed,
                "Create",
                http_template("http://example.test/items", "{}"),
            )],
        ),
    );
    write_config(dir.path(), &config(true, &[env_id], &[allowed], 15_000, 64));
    let history = dir.path().join("history");
    std::fs::create_dir_all(&history).unwrap();
    atomic_write_json(
        &history.join(format!("{}.json", id(9))),
        &Envelope::new(history_record(9, Some(allowed))),
    )
    .unwrap();
    atomic_write_json(
        &history.join(format!("{}.json", id(8))),
        &Envelope::new(history_record(8, Some(hidden))),
    )
    .unwrap();
    atomic_write_json(
        &history.join(format!("{}.json", id(7))),
        &Envelope::new(history_record(7, None)),
    )
    .unwrap();

    let session = connect(server(
        dir.path(),
        None,
        Arc::new(FakeTransport::default()),
        FakeHttpTransport::replying([]),
        Arc::new(InMemoryContractCache::new()),
    ))
    .await;
    let page = call(&session, "get_history", json!({})).await.unwrap();
    assert_eq!(page["records"].as_array().unwrap().len(), 1);
    assert_eq!(page["records"][0]["request_id"], allowed.to_string());
    assert_eq!(page["records"][0]["body"], "ok");
    let headers = page["records"][0]["headers"].as_array().unwrap();
    assert!(headers.iter().any(|header| header["source"] == "request"
        && header["name"] == "Authorization"
        && header["value"] == "***"));
    assert!(headers.iter().any(|header| header["source"] == "response"
        && header["name"] == "Set-Cookie"
        && header["value"] == "***"));
    assert_no_secrets(&page);

    write_config(dir.path(), &config(true, &[env_id], &[], 15_000, 64));
    let empty = call(&session, "get_history", json!({})).await.unwrap();
    assert!(empty["records"].as_array().unwrap().is_empty());
}

fn history_record(n: u128, request: Option<Uuid>) -> CallRecord {
    CallRecord {
        id: CallId(id(n)),
        literals: None,
        started_at_ms: n as f64,
        origin: request.map(|request_id| CallOrigin {
            collection_id: handshaker_core::collections::CollectionId(id(COLLECTION)),
            request_id: handshaker_core::collections::ItemId(request_id),
        }),
        elapsed_ms: 5,
        call: RecordedCall::Http {
            request: HttpTemplate {
                method: HttpMethod::Post,
                url_template: "http://example.test/items".into(),
                query: vec![],
                headers: vec![row("Authorization", "Bearer header-secret")],
                body: HttpBody::None,
                auth: RequestAuth::Inherit,
            },
            outcome: HttpOutcome::Response {
                response: HttpResponse {
                    status: 200,
                    reason: "OK".into(),
                    headers: vec![HeaderRow {
                        name: "Set-Cookie".into(),
                        value: "sid=cookie-secret".into(),
                    }],
                    body: ResponseBody::Text { text: "ok".into() },
                    size_bytes: 2,
                    elapsed_ms: 5,
                    truncation: None,
                    tls_used: None,
                },
            },
        },
        source: handshaker_core::history::RequestSource::User,
    }
}

#[tokio::test]
async fn bundle_supplies_requests_without_reading_the_data_dir_copies() {
    let dir = tempfile::tempdir().unwrap();
    let bundled = id(REQUEST);
    let decoy = id(OTHER_REQUEST);
    let env_id = environment_id("prod");
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "decoy",
            vec![request(
                decoy,
                "Decoy",
                http_template("http://example.test/decoy", "{}"),
            )],
        ),
    );
    let bundle_path = dir.path().join("export.json");
    write_bundle(
        &bundle_path,
        vec![collection(
            id(0xC2),
            "bundled",
            vec![request(
                bundled,
                "Bundled",
                http_template("http://example.test/bundled", "{}"),
            )],
        )],
        vec![env("prod", &[("token", "env-secret-value")])],
    );
    // Config lives in the data dir; the bundle file is also inside it, so the
    // fingerprint covers both. The server must not rewrite either.
    write_config(
        dir.path(),
        &config(true, &[env_id], &[bundled, decoy], 15_000, 64),
    );
    let before = fingerprint(dir.path());
    let session = connect(server(
        dir.path(),
        Some(bundle_path),
        Arc::new(FakeTransport::default()),
        FakeHttpTransport::replying([]),
        Arc::new(InMemoryContractCache::new()),
    ))
    .await;
    let listed = call(&session, "list_requests", json!({})).await.unwrap();
    assert_eq!(listed["requests"].as_array().unwrap().len(), 1);
    assert_eq!(listed["requests"][0]["name"], "Bundled");
    assert_eq!(listed["requests"][0]["collection"], "bundled");
    assert_no_secrets(&listed);
    assert_eq!(fingerprint(dir.path()), before);
}

#[tokio::test]
async fn initialize_and_discover_advertise_handshaker() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), &config(false, &[], &[], 15_000, 64));
    let grpc = Arc::new(FakeTransport::default());
    let http = FakeHttpTransport::replying([]);
    let cache = Arc::new(InMemoryContractCache::new());
    let legacy = connect(server(
        dir.path(),
        None,
        grpc.clone(),
        http.clone(),
        cache.clone(),
    ))
    .await;
    assert_server_identity(&legacy);
    let modern = connect_discovered(server(dir.path(), None, grpc, http, cache)).await;
    assert_server_identity(&modern);
}

fn assert_server_identity(session: &common::Session) {
    let info = session.client.peer_info().expect("server info");
    let server = info.server_info.as_ref().expect("serverInfo");
    assert_eq!(server.name, "handshaker-mcp");
    assert_eq!(server.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(server.title.as_deref(), Some("Handshaker MCP"));
    let instructions = info.instructions.as_deref().expect("instructions");
    for needle in [
        "Call list_requests first",
        "UUIDs returned by list_requests",
        "describe_method before send_request",
        "body_override replaces the entire request body",
        "not isError",
        "Settings -> MCP",
        "do not retry",
    ] {
        assert!(
            instructions.contains(needle),
            "{needle} missing from {instructions}"
        );
    }
    assert!(info.capabilities.tools.is_some());
    assert!(info.capabilities.prompts.is_none());
    assert!(info.capabilities.resources.is_none());
}

#[tokio::test]
async fn refusals_are_tool_errors_and_a_corrupt_store_is_a_protocol_error() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), &config(true, &[], &[], 15_000, 64));
    let session = connect(server(
        dir.path(),
        None,
        Arc::new(FakeTransport::default()),
        FakeHttpTransport::replying([]),
        Arc::new(InMemoryContractCache::new()),
    ))
    .await;

    let bad_id = call(&session, "get_request", json!({"request_id": "not-a-uuid"}))
        .await
        .unwrap_err()
        .expect_tool();
    assert!(bad_id.contains("not a UUID"), "{bad_id}");

    let unknown = call(&session, "not_a_tool", json!({}))
        .await
        .unwrap_err()
        .expect_protocol(-32602);
    assert!(unknown.contains("tool not found"), "{unknown}");

    let path = dir.path().join("mcp_config.json");
    let raw = b"not-json";
    std::fs::write(&path, raw).unwrap();
    let fault = call(&session, "list_requests", json!({}))
        .await
        .unwrap_err()
        .expect_protocol(-32603);
    assert!(fault.contains("persistence error"), "{fault}");
    assert_eq!(std::fs::read(&path).unwrap(), raw);
}

struct HangHttp {
    entered: Arc<std::sync::atomic::AtomicBool>,
    dropped: Arc<std::sync::atomic::AtomicBool>,
}

struct DropGuard(Arc<std::sync::atomic::AtomicBool>);

impl Drop for DropGuard {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl HttpTransport for HangHttp {
    async fn send(
        &self,
        _request: OutboundHttpRequest,
        _opts: HttpCallOptions,
    ) -> Result<HttpResponse, handshaker_core::CoreError> {
        self.entered
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _guard = DropGuard(self.dropped.clone());
        std::future::pending().await
    }
}

#[tokio::test]
async fn cancelled_send_drops_the_in_flight_call() {
    let dir = tempfile::tempdir().unwrap();
    let request_id = id(REQUEST);
    let env_id = environment_id("prod");
    write_environments(dir.path(), &[env("prod", &[])]);
    write_collection(
        dir.path(),
        &collection(
            id(COLLECTION),
            "payments",
            vec![request(
                request_id,
                "Hang",
                http_template("http://example.test/hang", "{}"),
            )],
        ),
    );
    write_config(
        dir.path(),
        &config(true, &[env_id], &[request_id], 30_000, 64),
    );
    let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let http = Arc::new(HangHttp {
        entered: entered.clone(),
        dropped: dropped.clone(),
    });
    let session = connect(server(
        dir.path(),
        None,
        Arc::new(FakeTransport::default()),
        http,
        Arc::new(InMemoryContractCache::new()),
    ))
    .await;
    let peer = session.client.peer().clone();
    let pending = tokio::spawn(async move {
        let args = json!({
            "request_id": request_id.to_string(),
            "env": env_id.to_string(),
        });
        peer.call_tool(
            CallToolRequestParams::new("send_request".to_string())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
    });
    let started = tokio::time::Instant::now();
    while !entered.load(std::sync::atomic::Ordering::SeqCst) {
        if started.elapsed() > Duration::from_secs(2) {
            panic!("send_request never reached the transport");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    pending.abort();
    let cancelled = tokio::time::Instant::now();
    while !dropped.load(std::sync::atomic::Ordering::SeqCst) {
        if cancelled.elapsed() > Duration::from_secs(2) {
            panic!("notifications/cancelled left the outbound call running");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let listed = call(&session, "list_requests", json!({})).await.unwrap();
    assert_eq!(listed["requests"][0]["name"], "Hang");
}
