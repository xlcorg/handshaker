//! Real stdio process and OS endpoint, with a scripted Agent IPC peer.
mod common;

use common::{failure, Mcp, ENV, ID, LIMIT};
use handshaker_core::agent::{
    endpoint,
    frame::{write_frame, Framer, MAX_FRAME_BYTES},
};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeServer as Stream;
#[cfg(unix)]
use tokio::net::{UnixListener as Listener, UnixStream as Stream};
use tokio::time::timeout;
#[cfg(windows)]
type Listener = Stream;

#[cfg(unix)]
fn listen(dir: &Path) -> Listener {
    let addr = endpoint::endpoint_with(
        dir,
        Some(dir.as_os_str()),
        &std::env::temp_dir(),
        endpoint::process_uid(),
    );
    std::fs::create_dir_all(addr.socket_path.parent().unwrap()).unwrap();
    Listener::bind(addr.socket_path).unwrap()
}

#[cfg(windows)]
fn listen(dir: &Path) -> Listener {
    let name = endpoint::agent_endpoint(dir).pipe_name;
    handshaker_agent_ipc_win::create_pipe_server(name, true)
        .unwrap()
        .into_inner()
}

struct Peer {
    stream: Stream,
    frames: Framer,
}

impl Peer {
    async fn accept(listener: Listener) -> Self {
        #[cfg(windows)]
        let stream = {
            timeout(LIMIT, listener.connect()).await.unwrap().unwrap();
            listener
        };
        #[cfg(unix)]
        let stream = timeout(LIMIT, listener.accept()).await.unwrap().unwrap().0;
        Self {
            stream,
            frames: Framer::new(),
        }
    }
    async fn read(&mut self) -> Value {
        timeout(
            LIMIT,
            self.frames.next_frame(&mut self.stream, MAX_FRAME_BYTES),
        )
        .await
        .unwrap()
        .unwrap()
        .expect("IPC peer closed")
    }
    async fn write(&mut self, value: Value) {
        write_frame(&mut self.stream, &value).await.unwrap();
    }
    async fn welcome(&mut self, token: &str) -> Value {
        let hello = self.read().await;
        assert_eq!(hello["frame"], "hello");
        assert_eq!(hello["protocol"], 2);
        assert_eq!(hello["token"], token);
        assert_eq!(hello["mcp_version"], env!("CARGO_PKG_VERSION"));
        self.write(json!({"frame":"welcome","protocol":2,"session_id":ID,"app_version":"test",
            "data_dir":"mock","limits":{"default_timeout_ms":15000,"max_timeout_ms":15000,"max_response_bytes":65536}})).await;
        hello
    }
    async fn reply(&mut self, call: &Value, value: Value) {
        self.write(
            json!({"frame":"reply","id":call["id"],"outcome":{"status":"ok","reply":value}}),
        )
        .await;
    }
}

fn success(response: &Value) -> &Value {
    let result = &response["result"];
    assert_eq!(result["isError"], false, "{response}");
    assert_eq!(result["content"].as_array().unwrap().len(), 1);
    assert_eq!(result["content"][0]["type"], "text");
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);
    &result["structuredContent"]
}

fn profile() -> (tempfile::TempDir, Listener, Mcp) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(endpoint::token_path(dir.path()), "token-one").unwrap();
    let listen = listen(dir.path());
    let client = Mcp::new(dir.path());
    (dir, listen, client)
}

#[tokio::test]
async fn modern_discovery_and_direct_requests_connect_without_initialize() {
    for method in ["server/discover", "tools/list", "tools/call"] {
        let (_dir, listener, mut mcp) = profile();
        let mut params = json!({"_meta":{
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{}
        }});
        if method == "tools/call" {
            params["name"] = json!("list_requests");
        }
        mcp.send(json!({"jsonrpc":"2.0","id":6,"method":method,"params":params}))
            .await;
        if method != "tools/call" {
            let result = mcp.recv().await;
            assert_eq!(result["result"]["resultType"], "complete", "{result}");
        }
        let mut peer = Peer::accept(listener).await;
        let hello = peer.welcome("token-one").await;
        assert_eq!(hello["client"], json!({"name":"MCP client","version":null}));
        if method == "tools/call" {
            let call = peer.read().await;
            assert_eq!(call["call"]["method"], "list_requests");
            peer.reply(&call, json!({"requests":[]})).await;
            success(&mcp.recv().await);
        }
        mcp.stop().await;
    }
}

#[tokio::test]
async fn one_session_multiplexes_replies_and_passes_through_filtered_results() {
    let (_dir, listener, mut mcp) = profile();
    mcp.init().await;
    let mut peer = Peer::accept(listener).await;
    let hello = peer.welcome("token-one").await;
    assert_eq!(hello["client"], json!({"name":"test-mcp","version":"1.2"}));
    let args = json!({"request_id":ID,"env":ENV,"timeout_ms":23,
         "body_override":{"kind":"form","fields":[{"key":"{{name}}","value":"{{$guid}}"}]},
         "query_override":[{"key":"q","value":"a"},{"key":"q","value":"b"}]});
    mcp.call(10, "list_requests", json!({})).await;
    mcp.call(12, "get_request", json!({"request_id":ID})).await;
    mcp.call(14, "describe_method", json!({"request_id":ID}))
        .await;
    mcp.call(16, "send_request", args.clone()).await;
    let mut calls = vec![];
    for id in 1..=4 {
        let call = peer.read().await;
        assert_eq!(call["frame"], "call");
        assert_eq!(call["id"], id);
        calls.push(call);
    }
    for call in calls.iter().rev() {
        let (id, value) = match call["call"]["method"].as_str().unwrap() {
            "list_requests" => (10, json!({"requests":[],"environments":[]})),
            "get_request" => (
                12,
                json!({"headers":[{"key":"authorization","value":"***"}]}),
            ),
            "describe_method" => (14, json!({"skeleton":"{}"})),
            "send_request" => {
                let mut params = call["call"].clone();
                params.as_object_mut().unwrap().remove("method");
                assert_eq!(params, args);
                (
                    16,
                    json!({"body":{"state":"truncated","text":"prefix","shown_bytes":6,"total_bytes":null}}),
                )
            }
            _ => panic!("unexpected call"),
        };
        peer.reply(call, value.clone()).await;
        let response = mcp.recv().await;
        assert_eq!(response["id"], id);
        assert_eq!(success(&response), &value);
    }
    mcp.stop().await;
}

#[tokio::test]
async fn cancellation_reaches_the_right_id_and_late_replies_are_ignored() {
    let (_dir, listener, mut mcp) = profile();
    mcp.init().await;
    let mut peer = Peer::accept(listener).await;
    peer.welcome("token-one").await;
    mcp.call(421, "send_request", json!({"request_id":ID,"env":ENV}))
        .await;
    let first = peer.read().await;
    mcp.send(
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":421}}),
    )
    .await;
    assert_eq!(
        peer.read().await,
        json!({"frame":"cancel","id":first["id"]})
    );
    peer.reply(&first, json!({"late":true})).await;
    mcp.call(422, "list_requests", json!({})).await;
    let second = peer.read().await;
    assert_ne!(first["id"], second["id"]);
    peer.reply(&second, json!({"fresh":true})).await;
    let mut response = mcp.recv().await;
    if response["id"] == 421 {
        assert_eq!(failure(&response)["code"], "Cancelled");
        response = mcp.recv().await;
    }
    assert_eq!(response["id"], 422);
    assert_eq!(success(&response), &json!({"fresh":true}));
    mcp.stop().await;
}

#[tokio::test]
async fn lost_send_is_never_replayed_even_if_the_app_restarts() {
    let (dir, listener, mut mcp) = profile();
    mcp.init().await;
    let mut peer = Peer::accept(listener).await;
    peer.welcome("token-one").await;
    mcp.call(
        11,
        "send_request",
        json!({"request_id":ID,"env":ENV,"query_override":[]}),
    )
    .await;
    let call = peer.read().await;
    assert_eq!(call["call"]["query_override"], json!([]));
    drop(peer);
    let err = failure(&mcp.recv().await);
    assert_eq!(err["code"], "ConnectionLost");
    assert!(err["message"]
        .as_str()
        .unwrap()
        .contains("may have been executed"));
    std::fs::write(endpoint::token_path(dir.path()), "token-two").unwrap();
    #[cfg(unix)]
    std::fs::remove_file(
        endpoint::endpoint_with(
            dir.path(),
            Some(dir.path().as_os_str()),
            &std::env::temp_dir(),
            endpoint::process_uid(),
        )
        .socket_path,
    )
    .unwrap();
    let mut next = Peer::accept(listen(dir.path())).await;
    next.welcome("token-two").await;
    assert!(timeout(Duration::from_millis(120), next.read())
        .await
        .is_err());
    mcp.call(12, "list_requests", json!({})).await;
    let list = next.read().await;
    assert_eq!(list["call"]["method"], "list_requests");
    next.reply(&list, json!({})).await;
    success(&mcp.recv().await);
    mcp.stop().await;
}

#[tokio::test]
async fn rejected_handshake_and_tool_failures_keep_their_error_categories() {
    for code in ["Unauthorized", "ConfigCorrupt", "Storage", "ProtocolMismatch"] {
        let (_dir, listener, mut mcp) = profile();
        mcp.init().await;
        let mut peer = Peer::accept(listener).await;
        assert_eq!(peer.read().await["frame"], "hello");
        mcp.call(1, "list_requests", json!({})).await;
        peer.write(json!({"frame":"rejected","error":{"code":code,"message":"rejected"}}))
            .await;
        let out = mcp.recv().await;
        if matches!(code, "ConfigCorrupt" | "Storage") {
            assert_eq!(out["error"]["code"], -32603);
            assert_eq!(out["error"]["message"], "rejected");
            assert_eq!(out["error"]["data"]["code"], code);
        } else {
            assert_eq!(failure(&out)["code"], code);
        }
        mcp.stop().await;
    }
}

#[tokio::test]
async fn oversized_outgoing_frame_is_rejected_before_it_reaches_the_app() {
    let (_dir, listener, mut mcp) = profile();
    mcp.init().await;
    let mut peer = Peer::accept(listener).await;
    peer.welcome("token-one").await;
    mcp.call(
        1,
        "send_request",
        json!({"request_id":ID,"env":ENV,
        "body_override":{"kind":"text","text":"x".repeat(MAX_FRAME_BYTES)}}),
    )
    .await;
    assert_eq!(failure(&mcp.recv().await)["code"], "FrameTooLarge");
    mcp.call(2, "list_requests", json!({})).await;
    let first = peer.read().await;
    assert_eq!(first["call"]["method"], "list_requests");
    peer.reply(&first, json!({})).await;
    success(&mcp.recv().await);
    mcp.stop().await;
}

#[tokio::test]
async fn app_started_later_gets_an_idle_connection_without_replaying_the_failed_call() {
    let dir = tempfile::tempdir().unwrap();
    let mut mcp = Mcp::new(dir.path());
    mcp.init().await;
    mcp.call(1, "list_requests", json!({})).await;
    assert_eq!(failure(&mcp.recv().await)["code"], "AppNotRunning");
    std::fs::write(endpoint::token_path(dir.path()), "new-app").unwrap();
    let mut peer = Peer::accept(listen(dir.path())).await;
    peer.welcome("new-app").await;
    assert!(timeout(Duration::from_millis(150), peer.read())
        .await
        .is_err());
    mcp.call(2, "get_request", json!({"request_id":ID})).await;
    let call = peer.read().await;
    assert_eq!(call["call"]["method"], "get_request");
    peer.reply(&call, json!({"id":ID})).await;
    success(&mcp.recv().await);
    mcp.stop().await;
}

#[tokio::test]
async fn discovery_initialize_and_a_call_share_the_pending_handshake() {
    let (_dir, listener, mut mcp) = profile();
    mcp.send(
        json!({"jsonrpc":"2.0","id":5,"method":"server/discover","params":{"_meta":{
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{},
            "io.modelcontextprotocol/clientInfo":{"name":"inline","version":"1"}
        }}}),
    )
    .await;
    assert_eq!(mcp.recv().await["id"], 5);
    let mut peer = Peer::accept(listener).await;
    mcp.init().await;
    mcp.call(6, "list_requests", json!({})).await;
    let hello = peer.welcome("token-one").await;
    assert_eq!(hello["client"], json!({"name":"inline","version":"1"}));
    let first = peer.read().await;
    assert_eq!(first["call"]["method"], "list_requests");
    peer.reply(&first, json!({})).await;
    success(&mcp.recv().await);
    mcp.stop().await;
    let eof = timeout(
        LIMIT,
        peer.frames
            .next_frame::<_, Value>(&mut peer.stream, MAX_FRAME_BYTES),
    )
    .await
    .unwrap();
    assert!(matches!(
        eof,
        Ok(None) | Err(handshaker_core::agent::frame::FrameFault::Io)
    ));
}

#[tokio::test]
async fn missing_launch_token_fails_before_hello() {
    let dir = tempfile::tempdir().unwrap();
    let listener = listen(dir.path());
    let mut mcp = Mcp::new(dir.path());
    mcp.init().await;
    mcp.call(41, "list_requests", json!({})).await;
    let mut peer = Peer::accept(listener).await;
    assert_eq!(failure(&mcp.recv().await)["code"], "Unauthorized");
    let eof = timeout(
        LIMIT,
        peer.frames
            .next_frame::<_, Value>(&mut peer.stream, MAX_FRAME_BYTES),
    )
    .await
    .unwrap();
    assert!(matches!(
        eof,
        Ok(None) | Err(handshaker_core::agent::frame::FrameFault::Io)
    ));
    mcp.stop().await;
}

#[tokio::test]
async fn v1_fallback_keeps_execution_tools_and_never_forwards_a_catalog_write() {
    let (dir, listener, mut mcp) = profile();
    mcp.init().await;
    let mut peer = Peer::accept(listener).await;
    assert_eq!(peer.read().await["protocol"], 2);
    #[cfg(unix)]
    let next = {
        let path = peer
            .stream
            .local_addr()
            .unwrap()
            .as_pathname()
            .unwrap()
            .to_owned();
        std::fs::remove_file(path).unwrap();
        listen(dir.path())
    };
    #[cfg(windows)]
    let next = handshaker_agent_ipc_win::create_pipe_server(
        endpoint::agent_endpoint(dir.path()).pipe_name,
        false,
    )
    .unwrap()
    .into_inner();
    peer.write(
        json!({"frame":"rejected","error":{"code":"ProtocolMismatch","message":"old version"}}),
    )
    .await;
    let mut legacy = Peer::accept(next).await;
    assert_eq!(legacy.read().await["protocol"], 1);
    legacy.write(json!({"frame":"welcome","protocol":1,"session_id":ID,"app_version":"test",
        "data_dir":"mock","limits":{"default_timeout_ms":15000,"max_timeout_ms":15000,"max_response_bytes":65536}})).await;
    mcp.call(
        1,
        "create_collection",
        json!({"operation_id":ID,"collection":{"name":"A","items":[]}}),
    )
    .await;
    assert_eq!(failure(&mcp.recv().await)["code"], "ProtocolMismatch");
    mcp.call(2, "list_requests", json!({})).await;
    let call = legacy.read().await;
    assert_eq!(call["call"]["method"], "list_requests");
    legacy.reply(&call, json!({"requests":[]})).await;
    success(&mcp.recv().await);
    mcp.stop().await;
}
