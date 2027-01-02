//! Exercise the four tools against a live app endpoint and a loopback HTTP service.
//! The verification driver also runs this test against the packaged stdio entry point.
use super::*;
use handshaker_core::agent::frame::MAX_FRAME_BYTES;
use handshaker_core::collections::MetadataRow;
use handshaker_core::history::RequestSource;
use rmcp::{
    model::{CallToolRequestParams, CallToolResult},
    transport::TokioChildProcess,
    ClientLifecycleMode, ClientServiceExt, ServiceExt,
};
use serde_json::json;
use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

fn tool(name: &'static str, args: Value) -> CallToolRequestParams {
    CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone())
}

fn content(result: CallToolResult, failed: bool) -> Value {
    assert_eq!(result.is_error, Some(failed), "{result:?}");
    assert_eq!(result.content.len(), 1);
    let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap();
    if !failed {
        assert_eq!(result.structured_content.as_ref(), Some(&value));
    }
    value
}

#[tokio::test]
async fn mcp_round_trip_through_the_live_app() {
    let http = MockServer::start().await;
    let built = lab(vec![], true);
    let mut deps = built.deps.clone();
    let dir = deps.data_dir.clone();
    let collections = Arc::new(
        handshaker_core::collections::FileCollectionStore::load(dir.join("collections")).unwrap(),
    );
    deps.catalog = Arc::new(Coordinator::new(&dir, collections.clone(), AgentHub::new()));
    let id = built.ids.request;
    let env = built.ids.env;
    let grpc = Uuid::from_u128(0x12);
    deps.sender = crate::state::AppState::load(&dir).unwrap().sender;
    let mut saved = saved_http(id);
    let RequestTemplate::Http(ref mut template) = saved.template else {
        unreachable!()
    };
    template.url_template = format!("{}/items", http.uri());
    template.body = HttpBody::Json {
        text: r#"{"id":"{{missing}}"}"#.into(),
    };
    template.query.push(MetadataRow {
        key: "q".into(),
        value: "{{missing}}".into(),
        enabled: true,
    });
    collections
        .upsert(collection(
            Uuid::from_u128(0x21),
            vec![saved, saved_grpc(grpc)],
        ))
        .unwrap();
    let secured_id = Uuid::from_u128(0x22);
    let mut secured = collection(secured_id, vec![]);
    secured.auth = SavedAuthConfig::EnvVar(handshaker_core::auth::EnvVarAuthConfig {
        env_var: "HANDSHAKER_TEST_PRIVATE".into(),
        header_name: "authorization".into(),
        prefix: "Bearer ".into(),
        environments: vec![],
    });
    collections.upsert(secured).unwrap();
    write_config(&dir, false, &[id, grpc], &[env], &[]);
    let app = start(deps, Duration::from_secs(45), MAX_FRAME_BYTES).await;

    // Revoke permission as the service receives the send. The response must
    // still use the original configuration, including its redaction policy.
    let config_dir = dir.clone();
    let hub = app.hub.clone();
    Mock::given(method("POST"))
        .respond_with(move |_: &wiremock::Request| {
            assert_eq!(hub.presence().sessions[0].in_flight, 1);
            write_config(&config_dir, false, &[id], &[env], &[]);
            ResponseTemplate::new(201)
                .insert_header("x-request-token", "private")
                .insert_header("set-cookie", "private")
                .set_body_string("x".repeat(70_000))
        })
        .expect(1)
        .mount(&http)
        .await;

    let mode = ClientLifecycleMode::Initialize;
    let client = if let Some(bin) = std::env::var_os("HANDSHAKER_MCP_TEST_BINARY") {
        let mut cmd = tokio::process::Command::new(bin);
        cmd.arg("--data-dir").arg(&dir);
        ().serve_with_lifecycle(TokioChildProcess::new(cmd).unwrap(), mode)
            .await
            .unwrap()
    } else {
        let (proxy_io, client_io) = tokio::io::duplex(1024 * 1024);
        let proxy = handshaker_mcp::HandshakerServer::production(dir.clone());
        tokio::spawn(async move {
            proxy
                .serve(proxy_io)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        ().serve_with_lifecycle(client_io, mode).await.unwrap()
    };

    let list = tool("list_requests", json!({}));
    assert_eq!(
        content(client.call_tool(list.clone()).await.unwrap(), true)["code"],
        "Disabled"
    );
    let session = app.hub.presence().sessions[0].clone();
    write_config(&dir, true, &[id, grpc], &[env], &[" X-Request-Token  "]);
    let catalog = content(client.call_tool(list.clone()).await.unwrap(), false);
    assert_eq!(catalog["requests"].as_array().unwrap().len(), 2);
    assert_eq!(catalog["environments"][0]["id"], env.to_string());
    let get = tool("get_request", json!({"request_id":id}));
    let saved = content(client.call_tool(get).await.unwrap(), false);
    assert_eq!(saved["query"][0]["value"], "{{missing}}");
    let describe = tool("describe_method", json!({"request_id":grpc}));
    let method = content(client.call_tool(describe).await.unwrap(), false);
    assert_eq!(method["service"], "test.Echo");
    assert_eq!(method["method"], "Send");

    let body = json!({"id":"{{name}} {{$guid}}"});
    let send = tool(
        "send_request",
        json!({"request_id":id, "env":env,
        "body_override":{"kind":"json","text":body.to_string()}, "query_override":[]}),
    );
    let report = content(client.call_tool(send.clone()).await.unwrap(), false);
    assert_eq!(report["status"]["code"], 201);
    assert_eq!(report["body"]["state"], "truncated");
    assert!(report.get("call_id").is_none());
    for name in ["x-request-token", "set-cookie"] {
        assert!(report["headers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["name"] == name && h["value"] == "***"));
    }
    let received = http.received_requests().await.unwrap();
    assert_eq!(received[0].url.query(), None);
    assert_eq!(received[0].body_json::<Value>().unwrap(), body);
    assert_eq!(
        content(client.call_tool(list).await.unwrap(), true)["code"],
        "Disabled"
    );
    write_config(&dir, true, &[id], &[], &[]);
    assert_eq!(
        content(client.call_tool(send).await.unwrap(), true)["code"],
        "NotAllowed"
    );
    assert_eq!(app.hub.presence().sessions, vec![session.clone()]);
    let rows = built.deps.history.list().rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].source,
        RequestSource::Agent {
            client: session.client,
            session_id: session.session_id
        }
    );

    let mut cfg = handshaker_core::mcp::load_mcp_config(&dir).unwrap();
    cfg.allowed_request_ids.clear();
    cfg.allowed_env_ids.insert(env);
    handshaker_core::mcp::store_mcp_config(&dir, &cfg).unwrap();
    let create = tool(
        "create_collection",
        json!({
            "operation_id":Uuid::new_v4(),
            "collection":{"name":"Agent draft","items":[
                {"type":"request","protocol":"http","name":"Probe","method":"GET","url_template":"https://example.test"}
            ]}
        }),
    );
    let created = content(client.call_tool(create.clone()).await.unwrap(), false);
    assert_eq!(
        content(client.call_tool(create).await.unwrap(), false),
        created
    );
    assert_eq!(app.hub.catalog_revision(), 1);
    let read = tool(
        "get_collection",
        json!({"collection_id":created["collection_id"]}),
    );
    let tree = content(client.call_tool(read).await.unwrap(), false);
    assert_eq!(tree["nodes"][0]["name"], "Probe");
    let get_new = tool("get_request", json!({"request_id":tree["nodes"][0]["id"]}));
    assert_eq!(
        content(client.call_tool(get_new).await.unwrap(), true)["code"],
        "NotAllowed"
    );
    let read = tool("get_collection", json!({"collection_id":secured_id}));
    let secured = content(client.call_tool(read).await.unwrap(), false);
    let add = |url: &str| {
        tool(
            "edit_collection",
            json!({
                "operation_id":Uuid::new_v4(), "collection_id":secured_id,
                "expected_revision":secured["revision"],
                "operations":[{"op":"add_request","parent":null,"ref":"@probe","request":{
                    "type":"request","protocol":"http","name":"Probe","method":"GET","url_template":url
                }}]
            }),
        )
    };
    let rejected = content(
        client
            .call_tool(add("https://example.test/?q=private"))
            .await
            .unwrap(),
        true,
    );
    assert_eq!(rejected["code"], "NotAllowed");
    assert_eq!(rejected["reason"], "protected_url");
    assert_eq!(rejected["field_path"], "/operations/0/request/url_template");
    assert!(rejected["next_action"].as_str().unwrap().contains("query"));
    assert!(!rejected.to_string().contains("private"));
    let added = content(client.call_tool(add(&http.uri())).await.unwrap(), false);
    assert_eq!(added["status"], "committed");
    let send_new = tool(
        "send_request",
        json!({"request_id":added["refs"]["@probe"],"env":env}),
    );
    let denied = content(client.call_tool(send_new).await.unwrap(), true);
    assert_eq!(denied["code"], "NotAllowed");
    assert!(denied["message"]
        .as_str()
        .unwrap()
        .contains("request has no current MCP execution approval"));
    assert_eq!(http.received_requests().await.unwrap().len(), 1);
    let list_new = tool("list_requests", json!({}));
    assert_eq!(
        content(client.call_tool(list_new).await.unwrap(), false)["requests"],
        json!([])
    );
    client.cancel().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !app.hub.presence().sessions.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
