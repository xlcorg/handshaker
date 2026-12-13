//! Drive the actual binary using MCP over stdin/stdout. All profile data is temporary.
use std::{path::Path, process::Stdio, time::Duration};

use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

pub const ID: &str = "00000000-0000-4000-8000-000000000001";
pub const ENV: &str = "00000000-0000-4000-8000-000000000002";
pub const LIMIT: Duration = Duration::from_secs(10);

pub struct Mcp {
    process: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

impl Mcp {
    pub fn new(dir: &Path) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_handshaker-mcp"))
            .arg("--data-dir")
            .arg(dir)
            .env("XDG_RUNTIME_DIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = process.stdin.take().unwrap();
        let output = BufReader::new(process.stdout.take().unwrap()).lines();
        Self {
            process,
            input,
            output,
        }
    }

    pub async fn send(&mut self, message: Value) {
        let mut bytes = serde_json::to_vec(&message).unwrap();
        bytes.push(b'\n');
        self.input.write_all(&bytes).await.unwrap();
    }

    pub async fn recv(&mut self) -> Value {
        let line = timeout(LIMIT, self.output.next_line())
            .await
            .expect("MCP timed out")
            .unwrap()
            .expect("MCP stdout closed");
        serde_json::from_str(&line).unwrap()
    }

    pub async fn init(&mut self) {
        self.send(
            json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"test-mcp","version":"1.2"}
            }}),
        )
        .await;
        let response = self.recv().await;
        let info = &response["result"];
        assert_eq!(info["serverInfo"]["name"], "handshaker-mcp", "{response}");
        assert_eq!(info["serverInfo"]["title"], "Handshaker MCP");
        assert_eq!(info["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
        assert!(info["instructions"]
            .as_str()
            .unwrap()
            .contains("list_requests"));
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
    }

    pub async fn call(&mut self, id: u32, name: &str, args: Value) {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":args}}))
            .await;
    }

    pub async fn stop(self) {
        let Self {
            mut process, input, ..
        } = self;
        drop(input);
        assert!(timeout(LIMIT, process.wait())
            .await
            .expect("proxy did not exit on EOF")
            .unwrap()
            .success());
    }
}

pub fn failure(response: &Value) -> Value {
    assert_eq!(response["result"]["isError"], true, "{response}");
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}
