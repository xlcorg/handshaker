mod common;

use common::{failure, Mcp, ENV, ID};
use serde_json::json;

#[tokio::test]
async fn closed_app_still_has_four_tools_and_an_unchanged_profile() {
    let dir = tempfile::tempdir().unwrap();
    let mut mcp = Mcp::new(dir.path());
    mcp.init().await;
    mcp.send(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .await;
    let list = mcp.recv().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let calls = [
        ("list_requests", json!({})),
        ("get_request", json!({"request_id":ID})),
        ("describe_method", json!({"request_id":ID})),
        ("send_request", json!({"request_id":ID,"env":ENV})),
    ];
    assert_eq!(tools.len(), calls.len());
    for (tool, (name, args)) in tools.iter().zip(calls) {
        assert_eq!(tool["name"], name);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(tool["outputSchema"]["type"], "object");
        assert_eq!(tool["annotations"]["readOnlyHint"], name != "send_request");
        mcp.call(2, name, args).await;
        assert_eq!(failure(&mcp.recv().await)["code"], "AppNotRunning");
    }
    let send = &tools[3];
    assert_eq!(send["annotations"]["destructiveHint"], true);
    assert_eq!(send["annotations"]["openWorldHint"], true);
    for field in ["body_override", "query_override", "timeout_ms"] {
        assert!(send["inputSchema"]["properties"].get(field).is_some());
    }
    for kind in ["json", "text", "form", "none"] {
        assert!(send["inputSchema"]
            .to_string()
            .contains(&json!(kind).to_string()));
    }
    mcp.call(3, "get_history", json!({})).await;
    assert_eq!(mcp.recv().await["error"]["code"], -32602);
    mcp.stop().await;
    assert!(dir.path().read_dir().unwrap().next().is_none());
}

#[tokio::test]
async fn rejects_unknown_fields_and_bad_types_without_disclosing_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let mut mcp = Mcp::new(dir.path());
    mcp.init().await;
    for (name, args) in [
        ("list_requests", json!({"extra":true})),
        ("get_request", json!({"request_id":"private-value"})),
        (
            "get_request",
            json!({"request_id":ID,"method":"send_request"}),
        ),
        (
            "describe_method",
            json!({"request_id":ID,"env":"private-value"}),
        ),
        (
            "send_request",
            json!({"request_id":ID,"env":ENV,"body_override":"private-value"}),
        ),
        (
            "send_request",
            json!({"request_id":ID,"env":ENV,"body_override":{"kind":"none","text":"private-value"}}),
        ),
        (
            "send_request",
            json!({"request_id":ID,"env":ENV,"query_override":[{"key":"q","value":"private-value","enabled":true}]}),
        ),
        (
            "send_request",
            json!({"request_id":ID,"env":ENV,"timeout_ms":0}),
        ),
        (
            "send_request",
            json!({"request_id":ID,"env":ENV,"timeout_ms":1.5}),
        ),
        (
            "send_request",
            json!({"request_id":ID,"env":ENV,"timeout_ms":300001}),
        ),
    ] {
        mcp.call(4, name, args).await;
        let out = mcp.recv().await;
        assert_eq!(failure(&out)["code"], "InvalidArgument");
        assert!(!out.to_string().contains("private-value"));
    }
    mcp.stop().await;
}
