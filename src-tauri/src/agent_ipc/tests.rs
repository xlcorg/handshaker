//! Behavior of the agent IPC server, driven through the real frame codec.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use handshaker_core::agent::endpoint::{agent_endpoint, token_path};
use handshaker_core::agent_wire::{
    BodyOverride, Call, CallRequest, ClientFrame, ClientInfo, Hello, SendParams, ServerFrame,
};
use handshaker_core::auth::{
    AuthCredentials, OAuth2ClientCredentialsConfig, RequestAuth, SavedAuthConfig,
    StaticTokenSource, TokenSource,
};
use handshaker_core::catalog::coordinator::Coordinator;
use handshaker_core::collections::{
    Collection, CollectionId, CollectionStore, InMemoryCollectionStore, Item, ItemId,
    RequestTemplate, SavedRequest,
};
use handshaker_core::env::in_memory::InMemoryEnvironmentStore;
use handshaker_core::env::{Environment, EnvironmentStore};
use handshaker_core::error::CoreError;
use handshaker_core::grpc::testing::{fixture_cached_contract, FakeTransport};
use handshaker_core::grpc::{
    ContractCache, ContractKey, ContractRead, InMemoryContractCache, UnaryOutcome,
};
use handshaker_core::history::{CallOutcome, FileHistoryStore, HttpOutcome, RecordedCall};
use handshaker_core::http::testing::status_response;
use handshaker_core::http::{
    HeaderRow, HttpBody, HttpCallOptions, HttpMethod, HttpResponse, HttpTransport, OnExceed,
    OutboundHttpRequest, ResponseBody,
};
use handshaker_core::mcp::{environment_id, store_mcp_config, McpConfig};
use handshaker_core::send::Sender;
use handshaker_core::vars::builtins::SystemBuiltins;
use indexmap::IndexMap;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeClient as ClientStream;
#[cfg(unix)]
use tokio::net::UnixStream as ClientStream;
use tokio::sync::Notify;
use uuid::Uuid;

use handshaker_core::agent::frame::{write_frame, Framer};
use super::{serve, AgentHub, AgentSink, PresenceSnap, ServeStatus, SharedDeps};

const GRPC_DECODE: usize = 16 * 1024 * 1024;

type CatalogEvent = (u64, Vec<Uuid>, Vec<Uuid>);

struct MemSink {
    failed: Mutex<Vec<String>>,
    catalog: Mutex<Vec<CatalogEvent>>,
}

impl AgentSink for MemSink {
    fn presence(&self, _snap: PresenceSnap) {}
    fn catalog_changed(&self, revision: u64, changed: Vec<Uuid>, removed: Vec<Uuid>) {
        self.catalog.lock().unwrap().push((revision, changed, removed));
    }
    fn history_changed(&self, _revision: u32) {}
    fn history_failed(&self, message: String) {
        self.failed.lock().expect("failed").push(message);
    }
}

struct ScriptedHttp {
    replies: Mutex<VecDeque<Result<HttpResponse, CoreError>>>,
    on_exceed: Mutex<Vec<OnExceed>>,
}

impl ScriptedHttp {
    fn new(replies: impl IntoIterator<Item = Result<HttpResponse, CoreError>>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into_iter().collect()),
            on_exceed: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl HttpTransport for ScriptedHttp {
    async fn send(
        &self,
        _request: OutboundHttpRequest,
        opts: HttpCallOptions,
    ) -> Result<HttpResponse, CoreError> {
        self.on_exceed.lock().expect("opts").push(opts.on_exceed);
        self.replies
            .lock()
            .expect("replies")
            .pop_front()
            .unwrap_or_else(|| Err(CoreError::Transport("no scripted response".into())))
    }
}

struct HoldHttp {
    entered: Arc<AtomicUsize>,
    release: Arc<Notify>,
    dropped: Arc<AtomicUsize>,
    response: HttpResponse,
}

#[async_trait]
impl HttpTransport for HoldHttp {
    async fn send(
        &self,
        _request: OutboundHttpRequest,
        _opts: HttpCallOptions,
    ) -> Result<HttpResponse, CoreError> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        let armed = Armed(self.dropped.clone());
        self.release.notified().await;
        armed.disarm();
        Ok(self.response.clone())
    }
}

struct HoldTokens {
    entered: Arc<AtomicUsize>,
    release: Arc<Notify>,
    dropped: Arc<AtomicUsize>,
}

#[async_trait]
impl TokenSource for HoldTokens {
    async fn header_for(
        &self,
        _cfg: &OAuth2ClientCredentialsConfig,
    ) -> Result<AuthCredentials, CoreError> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        let armed = Armed(self.dropped.clone());
        self.release.notified().await;
        armed.disarm();
        Ok(AuthCredentials {
            header_name: "authorization".into(),
            header_value: "Bearer fetched".into(),
        })
    }

    fn invalidate(&self, _cfg: &OAuth2ClientCredentialsConfig) {}
}

struct Armed(Arc<AtomicUsize>);

impl Armed {
    fn disarm(self) {
        std::mem::forget(self);
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct Ids {
    request: Uuid,
    env: Uuid,
    missing: Uuid,
}

struct Running {
    hub: Arc<AgentHub>,
    sink: Arc<MemSink>,
    token: String,
    socket: std::path::PathBuf,
    task: tokio::task::JoinHandle<ServeStatus>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn saved_http(id: Uuid) -> SavedRequest {
    SavedRequest {
        id: ItemId(id),
        name: "get item".into(),
        last_used_at: None,
        use_count: 0,
        template: RequestTemplate::Http(handshaker_core::collections::HttpTemplate {
            method: HttpMethod::Post,
            url_template: "http://127.0.0.1:9/items".into(),
            query: vec![],
            headers: vec![],
            body: HttpBody::Json { text: "{}".into() },
            auth: RequestAuth::Inherit,
            import_review: None,
        }),
    }
}

fn saved_grpc(id: Uuid) -> SavedRequest {
    SavedRequest {
        id: ItemId(id),
        name: "echo".into(),
        last_used_at: None,
        use_count: 0,
        template: RequestTemplate::Grpc(handshaker_core::collections::GrpcTemplate {
            address_template: "127.0.0.1:1".into(),
            tls_override: Some(false),
            service: "test.Echo".into(),
            method: "Send".into(),
            body_template: r#"{"id":"a"}"#.into(),
            metadata: vec![],
            auth: SavedAuthConfig::None,
        }),
    }
}

fn collection(id: Uuid, items: Vec<SavedRequest>) -> Collection {
    Collection {
        id: CollectionId(id),
        name: "demo".into(),
        items: items.into_iter().map(Item::Request).collect(),
        variables: IndexMap::new(),
        auth: SavedAuthConfig::None,
        default_tls: false,
        skip_tls_verify: false,
        pinned: false,
        description: None,
        created_at: 0.0,
        expanded: false,
        links: vec![],
    }
}

fn dev_env() -> Environment {
    Environment {
        name: "dev".into(),
        variables: IndexMap::new(),
        color: None,
        postman_source: None,
    }
}

fn write_config(
    dir: &std::path::Path,
    enabled: bool,
    requests: &[Uuid],
    envs: &[Uuid],
    extra: &[&str],
) {
    let _ = store_mcp_config(
        dir,
        &McpConfig {
            enabled,
            allowed_env_ids: envs.iter().copied().collect(),
            allowed_request_ids: requests.iter().copied().collect(),
            default_timeout_ms: 15_000,
            max_response_bytes: 65_536,
            extra_redacted_headers: extra.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        },
    );
}

struct Lab {
    _dir: tempfile::TempDir,
    deps: SharedDeps,
    ids: Ids,
    http: Arc<ScriptedHttp>,
    grpc: Arc<FakeTransport>,
}

fn lab(replies: Vec<Result<HttpResponse, CoreError>>, seed_contract: bool) -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let request = Uuid::from_u128(0x11);
    let grpc_id = Uuid::from_u128(0x12);
    let missing = Uuid::from_u128(0x13);
    let env = environment_id("dev");
    let cols = Arc::new(InMemoryCollectionStore::new());
    cols.upsert(collection(
        Uuid::from_u128(0x21),
        vec![saved_http(request), saved_grpc(grpc_id)],
    ))
    .unwrap();
    let envs = Arc::new(InMemoryEnvironmentStore::new());
    envs.upsert(dev_env()).unwrap();
    write_config(
        dir.path(),
        true,
        &[request, grpc_id, missing],
        &[env],
        &[" X-Request-Token  "],
    );
    let http = ScriptedHttp::new(replies);
    let grpc = Arc::new(FakeTransport::default());
    let cache = Arc::new(InMemoryContractCache::new());
    if seed_contract {
        cache.put(
            ContractKey {
                address: "127.0.0.1:1".into(),
                tls: false,
            },
            fixture_cached_contract(),
        );
    }
    let sender = Arc::new(Sender::new(
        grpc.clone(),
        http.clone(),
        Arc::new(StaticTokenSource {
            header: AuthCredentials {
                header_name: "authorization".into(),
                header_value: "Bearer static".into(),
            },
        }),
        cache.clone(),
        Arc::new(SystemBuiltins),
    ));
    let history = Arc::new(FileHistoryStore::load(&dir.path().join("history")).unwrap());
    let deps = SharedDeps {
        data_dir: dir.path().to_path_buf(),
        catalog: Arc::new(Coordinator::new(dir.path(), cols, AgentHub::new())),
        sender,
        contract_read: Arc::new(ContractRead::new(grpc.clone(), cache)),
        envs,
        history,
    };
    Lab {
        _dir: dir,
        deps,
        ids: Ids {
            request,
            env,
            missing,
        },
        http,
        grpc,
    }
}

async fn start(mut deps: SharedDeps, idle: Duration, max_frame: usize) -> Running {
    let data_dir = deps.data_dir.clone();
    let hub = AgentHub::new();
    deps.catalog = Arc::new(Coordinator::new(&data_dir, deps.catalog.store().clone(), hub.clone()));
    let sink = Arc::new(MemSink {
        failed: Mutex::new(Vec::new()),
        catalog: Mutex::new(Vec::new()),
    });
    hub.set_sink(sink.clone());
    hub.set_idle(idle);
    hub.set_max_frame(max_frame);
    let task = tokio::spawn(serve(hub.clone(), deps));
    let token = wait_token(&token_path(&data_dir)).await;
    let endpoint = agent_endpoint(&data_dir);
    #[cfg(unix)]
    let socket = endpoint.socket_path;
    #[cfg(windows)]
    let socket = endpoint.pipe_name.into();
    Running {
        hub,
        sink,
        token,
        socket,
        task,
    }
}

async fn wait_token(path: &std::path::Path) -> String {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.is_empty() {
                return text;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("agent token was not published");
}

async fn wait_count(flag: &AtomicUsize, n: usize) {
    for _ in 0..400 {
        if flag.load(Ordering::SeqCst) >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "count stayed at {}, wanted {n}",
        flag.load(Ordering::SeqCst)
    );
}

struct Client {
    framer: Framer,
    read: tokio::io::ReadHalf<ClientStream>,
    write: tokio::io::WriteHalf<ClientStream>,
}

impl Client {
    async fn connect(path: &std::path::Path) -> Self {
        let mut last = None;
        for _ in 0..50 {
            #[cfg(unix)]
            let result = ClientStream::connect(path).await;
            #[cfg(windows)]
            let result = handshaker_agent_ipc_win::connect_verified(path)
                .await
                .map(|pipe| pipe.into_inner());
            match result {
                Ok(stream) => {
                    let (read, write) = tokio::io::split(stream);
                    return Self {
                        framer: Framer::new(),
                        read,
                        write,
                    };
                }
                Err(err) => {
                    last = Some(err);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
        panic!("connect {}: {last:?}", path.display());
    }

    async fn send(&mut self, frame: &ClientFrame) {
        write_frame(&mut self.write, frame).await.unwrap();
    }

    async fn recv(&mut self) -> Option<ServerFrame> {
        self.framer
            .next_frame(&mut self.read, 8 * 1024 * 1024)
            .await
            .ok()
            .flatten()
    }

    async fn recv_within(&mut self, limit: Duration) -> Option<ServerFrame> {
        tokio::time::timeout(limit, self.recv())
            .await
            .ok()
            .flatten()
    }

    async fn hello(&mut self, token: &str, name: &str) -> Value {
        self.hello_with(1, token, name).await
    }

    async fn hello_with(&mut self, protocol: u32, token: &str, name: &str) -> Value {
        self.send(&ClientFrame::Hello(Hello {
            protocol,
            token: token.to_string(),
            client: ClientInfo {
                name: name.into(),
                version: Some("1".into()),
            },
            mcp_pid: std::process::id(),
            mcp_version: "0.4.0".into(),
        }))
        .await;
        let frame = self
            .recv_within(Duration::from_secs(2))
            .await
            .expect("welcome");
        serde_json::to_value(frame).unwrap()
    }

    async fn call(&mut self, id: u64, call: CallRequest) {
        self.send(&ClientFrame::Call(Call { id, call })).await;
    }

    async fn reply(&mut self, id: u64) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let frame = self.recv_within(left).await.expect("reply");
            let value = serde_json::to_value(frame).unwrap();
            if value.get("frame").and_then(|v| v.as_str()) == Some("pong") {
                continue;
            }
            if value.get("id").and_then(|v| v.as_u64()) == Some(id) {
                return value;
            }
        }
    }
}

fn text_response(text: &str, headers: Vec<HeaderRow>) -> HttpResponse {
    let mut response = status_response(200);
    response.reason = "OK".into();
    response.headers = headers;
    response.body = ResponseBody::Text { text: text.into() };
    response.size_bytes = text.len() as u64;
    response.tls_used = Some(false);
    response
}

fn send_http(id: Uuid, env: Uuid) -> CallRequest {
    CallRequest::SendRequest(SendParams {
        request_id: id,
        env,
        body_override: None,
        query_override: None,
        timeout_ms: None,
    })
}

#[tokio::test]
async fn wrong_token_is_rejected_and_a_second_instance_leaves_the_session() {
    let built = lab(vec![], false);
    let data_dir = built.deps.data_dir.clone();
    let running = start(built.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client
        .send(&ClientFrame::Hello(Hello {
            protocol: 1,
            token: "not-the-token".into(),
            client: ClientInfo {
                name: "cursor".into(),
                version: None,
            },
            mcp_pid: 1,
            mcp_version: "0".into(),
        }))
        .await;
    let rejected = client
        .recv_within(Duration::from_secs(2))
        .await
        .expect("rejected");
    let json = serde_json::to_value(&rejected).unwrap();
    assert!(json.get("id").is_none(), "{json}");
    assert_eq!(json["error"]["code"], "Unauthorized");
    assert!(client
        .recv_within(Duration::from_millis(500))
        .await
        .is_none());

    let mut live = Client::connect(&running.socket).await;
    let welcome = live.hello(&running.token, "cursor").await;
    assert_eq!(welcome["frame"], "welcome");
    let before = std::fs::read(token_path(&data_dir)).unwrap();
    let again = serve(AgentHub::new(), {
        // A second process-shaped serve against the same directory.
        let mut deps = lab(vec![], false).deps;
        deps.data_dir = data_dir.clone();
        deps
    })
    .await;
    assert_eq!(again, ServeStatus::AlreadyServed);
    assert_eq!(std::fs::read(token_path(&data_dir)).unwrap(), before);
    live.send(&ClientFrame::Ping {}).await;
    let pong = live
        .recv_within(Duration::from_secs(2))
        .await
        .expect("pong");
    assert!(matches!(pong, ServerFrame::Pong {}));
    let _ = running;
}

#[tokio::test]
async fn disabled_hello_still_welcomes_and_later_calls_follow_the_snapshot() {
    let built = lab(
        vec![
            Ok(text_response("kept", vec![])),
            Ok(text_response("next", vec![])),
        ],
        false,
    );
    let data_dir = built.deps.data_dir.clone();
    let ids = Ids {
        request: built.ids.request,
        env: built.ids.env,
        missing: built.ids.missing,
    };
    write_config(&data_dir, false, &[ids.request], &[ids.env], &[]);
    let http = built.http.clone();
    // Replace the scripted transport's replies by using Hold for the mid-flight part.
    // This test uses the scripted replies for the fast path and a separate hold below.
    let _ = http;
    let running = start(built.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    let welcome = client.hello(&running.token, "cursor").await;
    assert_eq!(welcome["frame"], "welcome");
    client.call(1, CallRequest::ListRequests {}).await;
    let disabled = client.reply(1).await;
    assert_eq!(disabled["outcome"]["error"]["code"], "Disabled");

    write_config(
        &data_dir,
        true,
        &[ids.request, ids.missing],
        &[ids.env],
        &[],
    );
    client
        .call(
            2,
            CallRequest::GetRequest {
                request_id: ids.missing,
            },
        )
        .await;
    let missing = client.reply(2).await;
    assert_eq!(missing["outcome"]["error"]["code"], "NotFound");
    client
        .call(
            3,
            CallRequest::GetRequest {
                request_id: Uuid::from_u128(0x99),
            },
        )
        .await;
    let denied = client.reply(3).await;
    assert_eq!(denied["outcome"]["error"]["code"], "NotAllowed");

    // Mid-flight: the accepted call keeps the enabled snapshot.
    // The scripted transport returns immediately, so swap in a hold by sending
    // before we can pause it. Use a fresh server with a hold transport instead.
    drop(client);
    drop(running);

    let entered = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let dropped = Arc::new(AtomicUsize::new(0));
    let hold = Arc::new(HoldHttp {
        entered: entered.clone(),
        release: release.clone(),
        dropped,
        response: text_response("kept", vec![]),
    });
    let held = hold_lab(hold, true);
    let data_dir = held.deps.data_dir.clone();
    let ids = Ids {
        request: held.ids.request,
        env: held.ids.env,
        missing: held.ids.missing,
    };
    let running = start(held.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    client.call(1, send_http(ids.request, ids.env)).await;
    wait_count(&entered, 1).await;
    write_config(&data_dir, false, &[ids.request], &[ids.env], &[]);
    release.notify_waiters();
    let finished = client.reply(1).await;
    assert_eq!(finished["outcome"]["status"], "ok");
    assert_eq!(finished["outcome"]["reply"]["body"]["text"], "kept");
    client.call(2, send_http(ids.request, ids.env)).await;
    let next = client.reply(2).await;
    assert_eq!(next["outcome"]["error"]["code"], "Disabled");

    write_config(&data_dir, true, &[ids.request], &[], &[]);
    client.call(3, send_http(ids.request, ids.env)).await;
    let revoked = client.reply(3).await;
    assert_eq!(revoked["outcome"]["error"]["code"], "NotAllowed");
}

fn hold_lab(hold: Arc<HoldHttp>, enabled: bool) -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let request = Uuid::from_u128(0x11);
    let env = environment_id("dev");
    let cols = Arc::new(InMemoryCollectionStore::new());
    cols.upsert(collection(Uuid::from_u128(0x21), vec![saved_http(request)]))
        .unwrap();
    let envs = Arc::new(InMemoryEnvironmentStore::new());
    envs.upsert(dev_env()).unwrap();
    write_config(dir.path(), enabled, &[request], &[env], &[]);
    let grpc = Arc::new(FakeTransport::default());
    let cache = Arc::new(InMemoryContractCache::new());
    let sender = Arc::new(Sender::new(
        grpc.clone(),
        hold,
        Arc::new(StaticTokenSource {
            header: AuthCredentials {
                header_name: "authorization".into(),
                header_value: "Bearer static".into(),
            },
        }),
        cache.clone(),
        Arc::new(SystemBuiltins),
    ));
    let deps = SharedDeps {
        data_dir: dir.path().to_path_buf(),
        catalog: Arc::new(Coordinator::new(dir.path(), cols, AgentHub::new())),
        sender,
        contract_read: Arc::new(ContractRead::new(grpc.clone(), cache)),
        envs,
        history: Arc::new(FileHistoryStore::load(&dir.path().join("history")).unwrap()),
    };
    Lab {
        _dir: dir,
        deps,
        ids: Ids {
            request,
            env,
            missing: Uuid::from_u128(0x13),
        },
        http: ScriptedHttp::new([]),
        grpc,
    }
}

#[tokio::test]
async fn protocol_violations_close_the_connection() {
    let built = lab(vec![Ok(text_response("ok", vec![]))], false);
    let running = start(built.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;

    let mut early = Client::connect(&running.socket).await;
    early.call(1, CallRequest::ListRequests {}).await;
    assert!(early.recv_within(Duration::from_secs(1)).await.is_none());

    let mut twice = Client::connect(&running.socket).await;
    twice.hello(&running.token, "cursor").await;
    twice
        .send(&ClientFrame::Hello(Hello {
            protocol: 1,
            token: running.token.clone(),
            client: ClientInfo {
                name: "cursor".into(),
                version: None,
            },
            mcp_pid: 1,
            mcp_version: "0".into(),
        }))
        .await;
    assert!(twice.recv_within(Duration::from_secs(1)).await.is_none());

    let mut dup = Client::connect(&running.socket).await;
    dup.hello(&running.token, "cursor").await;
    let call = CallRequest::ListRequests {};
    dup.call(7, call.clone()).await;
    dup.call(7, call).await;
    let mut saw_ok = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while tokio::time::Instant::now() < deadline {
        match dup.recv_within(Duration::from_millis(200)).await {
            Some(frame) => {
                let value = serde_json::to_value(frame).unwrap();
                if value["id"] == 7 && value["outcome"]["status"] == "ok" {
                    saw_ok += 1;
                }
            }
            None => break,
        }
    }
    assert!(saw_ok <= 1);
    assert!(dup.recv_within(Duration::from_millis(200)).await.is_none());
}

#[tokio::test]
async fn call_and_cancel_in_one_packet_produce_one_reply() {
    let entered = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let hold = Arc::new(HoldHttp {
        entered: entered.clone(),
        release,
        dropped: Arc::new(AtomicUsize::new(0)),
        response: text_response("should-not-run", vec![]),
    });
    let held = hold_lab(hold, true);
    let ids = Ids {
        request: held.ids.request,
        env: held.ids.env,
        missing: held.ids.missing,
    };
    let running = start(held.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    let mut bytes = serde_json::to_vec(&ClientFrame::Call(Call {
        id: 1,
        call: send_http(ids.request, ids.env),
    }))
    .unwrap();
    bytes.push(b'\n');
    let mut cancel = serde_json::to_vec(&ClientFrame::Cancel { id: 1 }).unwrap();
    cancel.push(b'\n');
    bytes.extend_from_slice(&cancel);
    client.write.write_all(&bytes).await.unwrap();
    let reply = client
        .recv_within(Duration::from_secs(2))
        .await
        .expect("one reply");
    let json = serde_json::to_value(reply).unwrap();
    assert_eq!(json["id"], 1);
    assert_eq!(json["outcome"]["error"]["code"], "Cancelled");
    client.send(&ClientFrame::Ping {}).await;
    let pong = client
        .recv_within(Duration::from_secs(1))
        .await
        .expect("pong");
    assert!(matches!(pong, ServerFrame::Pong {}));
}

#[tokio::test]
async fn cancel_during_reflection_and_oauth_fetch() {
    let dir_owner = tempfile::tempdir().unwrap();
    let request = Uuid::from_u128(0x31);
    let env = environment_id("dev");
    let cols = Arc::new(InMemoryCollectionStore::new());
    cols.upsert(collection(Uuid::from_u128(0x32), vec![saved_grpc(request)]))
        .unwrap();
    let envs = Arc::new(InMemoryEnvironmentStore::new());
    envs.upsert(dev_env()).unwrap();
    write_config(dir_owner.path(), true, &[request], &[env], &[]);
    let grpc = Arc::new(FakeTransport::default());
    *grpc.channel_delay.lock().await = Some(Duration::from_secs(60));
    let cache = Arc::new(InMemoryContractCache::new());
    let sender = Arc::new(Sender::new(
        grpc.clone(),
        ScriptedHttp::new([]),
        Arc::new(StaticTokenSource {
            header: AuthCredentials {
                header_name: "authorization".into(),
                header_value: "Bearer static".into(),
            },
        }),
        cache.clone(),
        Arc::new(SystemBuiltins),
    ));
    let deps = SharedDeps {
        data_dir: dir_owner.path().to_path_buf(),
        catalog: Arc::new(Coordinator::new(dir_owner.path(), cols, AgentHub::new())),
        sender,
        contract_read: Arc::new(ContractRead::new(grpc.clone(), cache)),
        envs,
        history: Arc::new(FileHistoryStore::load(&dir_owner.path().join("history")).unwrap()),
    };
    let running = start(deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    client
        .call(
            1,
            CallRequest::DescribeMethod {
                request_id: request,
                env: None,
            },
        )
        .await;
    wait_count_async(&grpc).await;
    client.send(&ClientFrame::Cancel { id: 1 }).await;
    let reply = client.reply(1).await;
    assert_eq!(reply["outcome"]["error"]["code"], "Cancelled");
    drop(client);
    drop(running);
    drop(dir_owner);

    let entered = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicUsize::new(0));
    let tokens = Arc::new(HoldTokens {
        entered: entered.clone(),
        release: Arc::new(Notify::new()),
        dropped: dropped.clone(),
    });
    let dir = tempfile::tempdir().unwrap();
    let request = Uuid::from_u128(0x41);
    let env = environment_id("dev");
    let cols = Arc::new(InMemoryCollectionStore::new());
    cols.upsert(collection(
        Uuid::from_u128(0x42),
        vec![oauth_request(request)],
    ))
    .unwrap();
    let envs = Arc::new(InMemoryEnvironmentStore::new());
    envs.upsert(dev_env()).unwrap();
    write_config(dir.path(), true, &[request], &[env], &[]);
    let cache = Arc::new(InMemoryContractCache::new());
    let sender = Arc::new(Sender::new(
        Arc::new(FakeTransport::default()),
        ScriptedHttp::new([]),
        tokens,
        cache.clone(),
        Arc::new(SystemBuiltins),
    ));
    let deps = SharedDeps {
        data_dir: dir.path().to_path_buf(),
        catalog: Arc::new(Coordinator::new(dir.path(), cols, AgentHub::new())),
        sender,
        contract_read: Arc::new(ContractRead::new(Arc::new(FakeTransport::default()), cache)),
        envs,
        history: Arc::new(FileHistoryStore::load(&dir.path().join("history")).unwrap()),
    };
    let running = start(deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    client.call(1, send_http(request, env)).await;
    wait_count(&entered, 1).await;
    client.send(&ClientFrame::Cancel { id: 1 }).await;
    let reply = client.reply(1).await;
    assert_eq!(reply["outcome"]["error"]["code"], "Cancelled");
    wait_count(&dropped, 1).await;
    let _ = dir;
}

async fn wait_count_async(grpc: &FakeTransport) {
    for _ in 0..400 {
        if grpc.channel_calls.load(Ordering::Relaxed) >= 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("reflection did not reach the transport");
}

fn oauth_request(id: Uuid) -> SavedRequest {
    SavedRequest {
        id: ItemId(id),
        name: "oauth".into(),
        last_used_at: None,
        use_count: 0,
        template: RequestTemplate::Http(handshaker_core::collections::HttpTemplate {
            method: HttpMethod::Get,
            url_template: "http://127.0.0.1:9/oauth".into(),
            query: vec![],
            headers: vec![],
            body: HttpBody::None,
            import_review: None,
            auth: RequestAuth::Override(SavedAuthConfig::OAuth2ClientCredentials(
                OAuth2ClientCredentialsConfig {
                    token_url: "https://auth.test/token".into(),
                    client_id: "id".into(),
                    client_secret: "oauth-secret-value".into(),
                    scopes: vec![],
                    header_name: "authorization".into(),
                    prefix: "Bearer ".into(),
                    environments: vec![],
                },
            )),
        }),
    }
}

#[tokio::test]
async fn result_too_large_does_not_drop_the_other_call() {
    let huge = text_response(
        "tiny",
        vec![HeaderRow {
            name: "x-big".into(),
            value: "A".repeat(8_000),
        }],
    );
    let small = text_response(
        "ok",
        vec![HeaderRow {
            name: "content-type".into(),
            value: "text/plain".into(),
        }],
    );
    let built = lab(vec![Ok(huge), Ok(small)], false);
    let ids = Ids {
        request: built.ids.request,
        env: built.ids.env,
        missing: built.ids.missing,
    };
    let running = start(built.deps, Duration::from_secs(45), 2_000).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    client.call(1, send_http(ids.request, ids.env)).await;
    client.call(2, send_http(ids.request, ids.env)).await;
    let first = client.reply(1).await;
    let second = client.reply(2).await;
    let codes = [code_of(&first), code_of(&second)];
    assert!(codes.contains(&"ResultTooLarge"), "{first} {second}");
    assert!(codes.contains(&"ok"), "{first} {second}");
    let ok = if code_of(&first) == "ok" {
        first
    } else {
        second
    };
    assert_eq!(ok["outcome"]["reply"]["body"]["text"], "ok");
    client.send(&ClientFrame::Ping {}).await;
    assert!(matches!(
        client.recv_within(Duration::from_secs(1)).await,
        Some(ServerFrame::Pong {})
    ));
}

fn code_of(value: &Value) -> &str {
    value["outcome"]["error"]["code"]
        .as_str()
        .or_else(|| value["outcome"]["status"].as_str())
        .unwrap_or("")
}

#[tokio::test]
async fn busy_limits_and_eof_cancels_the_rest() {
    let entered = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicUsize::new(0));
    let hold = Arc::new(HoldHttp {
        entered: entered.clone(),
        release: Arc::new(Notify::new()),
        dropped: dropped.clone(),
        response: text_response("late", vec![]),
    });
    let held = hold_lab(hold, true);
    let ids = Ids {
        request: held.ids.request,
        env: held.ids.env,
        missing: held.ids.missing,
    };
    let running = start(held.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut a = Client::connect(&running.socket).await;
    a.hello(&running.token, "one").await;
    for id in 1..=4 {
        a.call(id, send_http(ids.request, ids.env)).await;
    }
    wait_count(&entered, 4).await;
    a.call(5, send_http(ids.request, ids.env)).await;
    let busy = a.reply(5).await;
    assert_eq!(busy["outcome"]["error"]["code"], "Busy");

    let mut b = Client::connect(&running.socket).await;
    b.hello(&running.token, "two").await;
    for id in 1..=4 {
        b.call(id, send_http(ids.request, ids.env)).await;
    }
    wait_count(&entered, 8).await;
    let mut c = Client::connect(&running.socket).await;
    c.hello(&running.token, "three").await;
    c.call(1, send_http(ids.request, ids.env)).await;
    let ninth = c.reply(1).await;
    assert_eq!(ninth["outcome"]["error"]["code"], "Busy");

    drop(a);
    drop(b);
    wait_count(&dropped, 8).await;
}

#[tokio::test]
async fn a_burst_larger_than_the_reply_queue_returns_busy_for_each_excess_call() {
    let hold = Arc::new(HoldHttp {
        entered: Arc::new(AtomicUsize::new(0)),
        release: Arc::new(Notify::new()),
        dropped: Arc::new(AtomicUsize::new(0)),
        response: text_response("late", vec![]),
    });
    let held = hold_lab(hold.clone(), true);
    let running = start(held.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "test").await;
    let mut burst = Vec::new();
    for id in 1..=15 {
        let frame = ClientFrame::Call(Call {
            id,
            call: send_http(held.ids.request, held.ids.env),
        });
        write_frame(&mut burst, &frame).await.unwrap();
    }
    client.write.write_all(&burst).await.unwrap();
    for id in 5..=15 {
        assert_eq!(code_of(&client.reply(id).await), "Busy");
    }
    wait_count(&hold.entered, 4).await;
    assert_eq!(hold.entered.load(Ordering::SeqCst), 4);
    client.send(&ClientFrame::Bye {}).await;
    wait_count(&hold.dropped, 4).await;
}

#[tokio::test]
async fn silence_timeout_drops_the_session() {
    let built = lab(vec![], false);
    let running = start(built.deps, Duration::from_millis(300), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    client.send(&ClientFrame::Ping {}).await;
    assert!(matches!(
        client.recv_within(Duration::from_secs(1)).await,
        Some(ServerFrame::Pong {})
    ));
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(client.recv_within(Duration::from_secs(1)).await.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn parallel_binds_claim_one_owner_and_recover_a_stale_socket() {
    use super::{bind_socket, Bind};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.sock");
    drop(tokio::net::UnixListener::bind(&path).unwrap());
    let (a, b) = tokio::join!(bind_socket(&path), bind_socket(&path));
    let (listener, owner) = match (a.unwrap(), b.unwrap()) {
        (Bind::Serving(listener, owner), Bind::AlreadyServed)
        | (Bind::AlreadyServed, Bind::Serving(listener, owner)) => (listener, owner),
        _ => panic!("expected exactly one owner"),
    };
    let _client = ClientStream::connect(&path).await.unwrap();
    drop(listener);
    // The owner retains exclusivity even when the socket appears stale.
    assert!(matches!(
        bind_socket(&path).await.unwrap(),
        Bind::AlreadyServed
    ));
    drop(owner);
    assert!(matches!(
        bind_socket(&path).await.unwrap(),
        Bind::Serving(..)
    ));
}

#[tokio::test]
async fn blocked_reply_does_not_prevent_cancel_or_idle_expiry() {
    use tokio::io::AsyncReadExt;
    let hold = Arc::new(HoldHttp {
        entered: Arc::new(AtomicUsize::new(0)),
        release: Arc::new(Notify::new()),
        dropped: Arc::new(AtomicUsize::new(0)),
        response: text_response(&"x".repeat(4096), vec![]),
    });
    let held = hold_lab(hold.clone(), true);
    let hub = AgentHub::new();
    hub.set_idle(Duration::from_millis(500));
    let (mut client, server) = tokio::io::duplex(512);
    let session = tokio::spawn(super::run_session(
        server,
        hub.clone(),
        held.deps,
        "token".into(),
    ));
    let hello = ClientFrame::Hello(Hello {
        protocol: 1,
        token: "token".into(),
        client: ClientInfo {
            name: "test".into(),
            version: None,
        },
        mcp_pid: 1,
        mcp_version: "test".into(),
    });
    write_frame(&mut client, &hello).await.unwrap();
    let welcome: ServerFrame = Framer::new()
        .next_frame(&mut client, 8192)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(welcome, ServerFrame::Welcome(_)));
    let call = |id| {
        ClientFrame::Call(Call {
            id,
            call: send_http(held.ids.request, held.ids.env),
        })
    };
    write_frame(&mut client, &call(1)).await.unwrap();
    wait_count(&hold.entered, 1).await;
    hold.release.notify_one();
    // Consume a single byte to establish that the 4 KiB reply is in progress.
    assert_eq!(client.read_u8().await.unwrap(), b'{');
    write_frame(&mut client, &call(2)).await.unwrap();
    wait_count(&hold.entered, 2).await;
    write_frame(&mut client, &ClientFrame::Cancel { id: 2 })
        .await
        .unwrap();
    wait_count(&hold.dropped, 1).await;
    assert_eq!(hub.presence().sessions.len(), 1);
    write_frame(&mut client, &call(3)).await.unwrap();
    wait_count(&hold.entered, 3).await;
    tokio::time::timeout(Duration::from_secs(2), session)
        .await
        .unwrap()
        .unwrap();
    wait_count(&hold.dropped, 2).await;
    assert!(hub.presence().sessions.is_empty());
}

#[tokio::test]
async fn history_preserves_overrides_and_faults_across_reload() {
    let built = lab(
        vec![
            Ok(text_response("done", vec![])),
            Err(CoreError::Auth(
                "invalid_client: provider echoed a-raw-client-secret".into(),
            )),
        ],
        true,
    );
    let grpc_id = Uuid::from_u128(0x12);
    let http_id = built.ids.request;
    let mut saved = saved_http(http_id);
    let RequestTemplate::Http(http) = &mut saved.template else {
        unreachable!()
    };
    http.query.push(handshaker_core::collections::MetadataRow {
        key: "old".into(),
        value: "{{missing}}".into(),
        enabled: true,
    });
    http.body = HttpBody::Json {
        text: "{{missing}}".into(),
    };
    built
        .deps
        .catalog
        .store()
        .upsert(collection(
            Uuid::from_u128(0x21),
            vec![saved, saved_grpc(grpc_id)],
        ))
        .unwrap();
    *built.grpc.outcome.lock().await = Some(Err(CoreError::Transport("connection refused".into())));
    let history_dir = built.deps.data_dir.join("history");
    let running = start(built.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "test").await;
    let body = BodyOverride::Json {
        text: r#"{"id":"{{missing}} {{$guid}}"}"#.into(),
    };
    let send = |request_id| {
        CallRequest::SendRequest(SendParams {
            request_id,
            env: built.ids.env,
            body_override: Some(body.clone()),
            query_override: (request_id == http_id).then(Vec::new),
            timeout_ms: None,
        })
    };
    client.call(1, send(http_id)).await;
    assert_eq!(code_of(&client.reply(1).await), "ok");
    client.call(2, send(http_id)).await;
    let auth = client.reply(2).await;
    assert_eq!(code_of(&auth), "Execution");
    assert!(!auth.to_string().contains("a-raw-client-secret"));
    client.call(3, send(grpc_id)).await;
    assert_eq!(code_of(&client.reply(3).await), "Execution");

    let history = FileHistoryStore::load(&history_dir).unwrap();
    let rows = history.list().rows;
    assert_eq!(rows.len(), 3);
    let mut seen = (false, false, false);
    for row in rows {
        let record = history.get(row.id).unwrap().unwrap();
        let literals = record.literals.unwrap();
        match record.call {
            RecordedCall::Http { request, outcome } => {
                assert!(request.query.is_empty());
                let replay = literals.replay_http(&request);
                assert_eq!(replay.body.as_ref(), Some(&body));
                assert_eq!(replay.query, Some(vec![]));
                match outcome {
                    HttpOutcome::Response { .. } => seen.0 = true,
                    HttpOutcome::Fault { fault } => {
                        assert_eq!(fault.kind, "auth");
                        assert!(!fault.message.contains("a-raw-client-secret"));
                        seen.1 = true;
                    }
                }
            }
            RecordedCall::Grpc { request, outcome } => {
                assert_eq!(literals.replay_grpc(&request).body.as_ref(), Some(&body));
                assert!(matches!(outcome, CallOutcome::UnaryFault { .. }));
                seen.2 = true;
            }
        }
    }
    assert_eq!(seen, (true, true, true));
}

#[tokio::test]
async fn timeout_records_a_fault_without_waiting_for_the_service() {
    let held = hold_lab(
        Arc::new(HoldHttp {
            entered: Arc::new(AtomicUsize::new(0)),
            release: Arc::new(Notify::new()),
            dropped: Arc::new(AtomicUsize::new(0)),
            response: text_response("late", vec![]),
        }),
        true,
    );
    let history = held.deps.history.clone();
    let running = start(held.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "test").await;
    let mut call = send_http(held.ids.request, held.ids.env);
    if let CallRequest::SendRequest(params) = &mut call {
        params.timeout_ms = Some(10);
    }
    client.call(1, call).await;
    assert_eq!(code_of(&client.reply(1).await), "DeadlineExceeded");
    let record = history.get(history.list().rows[0].id).unwrap().unwrap();
    assert!(matches!(record.call, RecordedCall::Http {
        outcome: HttpOutcome::Fault { fault }, ..
    } if fault.kind == "timeout"));
}

#[tokio::test]
async fn oversized_replies_preserve_full_sizes_only_if_known() {
    use handshaker_core::http::Truncation;
    let cut = |body, total_bytes| HttpResponse {
        body,
        size_bytes: 4096,
        truncation: Some(Truncation {
            kept_bytes: 4096,
            total_bytes,
        }),
        ..status_response(200)
    };
    let built = lab(
        vec![
            Ok(cut(ResponseBody::Binary, Some(10_000))),
            Ok(cut(ResponseBody::Binary, None)),
            Ok(cut(
                ResponseBody::Text {
                    text: "x".repeat(4096),
                },
                None,
            )),
        ],
        false,
    );
    let running = start(built.deps, Duration::from_secs(45), 1200).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "test").await;
    for id in 1..=3 {
        client
            .call(id, send_http(built.ids.request, built.ids.env))
            .await;
        let reply = client.reply(id).await;
        let body = &reply["outcome"]["reply"]["body"];
        match id {
            1 => assert_eq!(body["bytes"], 10_000),
            2 => assert_eq!(body.get("bytes"), Some(&Value::Null)),
            _ => {
                assert_eq!(body["state"], "truncated");
                assert!(body["shown_bytes"].as_u64().unwrap() < 4096);
                assert_eq!(body.get("total_bytes"), Some(&Value::Null));
            }
        }
    }
}

#[tokio::test]
async fn history_records_the_agent_and_a_failed_append_still_returns_the_report() {
    let built = lab(vec![Ok(text_response("saved", vec![]))], false);
    let data_dir = built.deps.data_dir.clone();
    let ids = Ids {
        request: built.ids.request,
        env: built.ids.env,
        missing: built.ids.missing,
    };
    let history_dir = data_dir.join("history");
    let running = start(built.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    let welcome = client.hello(&running.token, "cursor").await;
    let session_id = welcome["session_id"].as_str().unwrap().to_string();
    client.call(1, send_http(ids.request, ids.env)).await;
    let ok = client.reply(1).await;
    assert_eq!(ok["outcome"]["status"], "ok");
    let loaded = FileHistoryStore::load(&history_dir).unwrap();
    let row = loaded.list().rows.into_iter().next().expect("row");
    match row.source {
        handshaker_core::history::RequestSource::Agent {
            client,
            session_id: stored,
        } => {
            assert_eq!(client, "cursor");
            assert_eq!(stored.to_string(), session_id);
        }
        other => panic!("expected agent source, got {other:?}"),
    }

    let entered = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let hold = Arc::new(HoldHttp {
        entered: entered.clone(),
        release: release.clone(),
        dropped: Arc::new(AtomicUsize::new(0)),
        response: text_response("visible", vec![]),
    });
    let held = hold_lab(hold, true);
    let hist = held.deps.data_dir.join("history");
    // A regular file in place of the directory reliably blocks append on every OS.
    std::fs::write(&hist, b"blocked").unwrap();
    let ids = Ids {
        request: held.ids.request,
        env: held.ids.env,
        missing: held.ids.missing,
    };
    let running = start(held.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    client.call(1, send_http(ids.request, ids.env)).await;
    wait_count(&entered, 1).await;
    release.notify_waiters();
    let report = client.reply(1).await;
    assert_eq!(report["outcome"]["status"], "ok");
    assert_eq!(report["outcome"]["reply"]["body"]["text"], "visible");
    for _ in 0..50 {
        if !running.sink.failed.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!running.sink.failed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn responses_and_errors_are_redacted() {
    let http = text_response(
        "{}",
        vec![
            HeaderRow {
                name: "Authorization".into(),
                value: "Bearer super-secret".into(),
            },
            HeaderRow {
                name: "x-request-token".into(),
                value: "extra-secret".into(),
            },
            HeaderRow {
                name: "content-type".into(),
                value: "application/json".into(),
            },
        ],
    );
    let built = lab(vec![Ok(http)], true);
    *built.grpc.outcome.lock().await = Some(Ok(UnaryOutcome {
        status_code: 0,
        status_message: "OK".into(),
        response_json: Some(r#"{"id":"a"}"#.into()),
        trailing_metadata: [
            ("authorization".into(), "Bearer meta-secret".into()),
            ("x-api-key".into(), "key-secret".into()),
            ("x-trace".into(), "keep-me".into()),
        ]
        .into_iter()
        .collect(),
        status_details: vec![],
        elapsed_ms: 3,
    }));
    let data_dir = built.deps.data_dir.clone();
    let request = built.ids.request;
    let env = built.ids.env;
    let grpc_id = Uuid::from_u128(0x12);
    let http_transport = built.http.clone();
    let grpc = built.grpc.clone();
    let running = start(built.deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    client.call(1, send_http(request, env)).await;
    let http_reply = client.reply(1).await;
    let http_text = http_reply.to_string();
    assert!(!http_text.contains("super-secret"), "{http_text}");
    assert!(!http_text.contains("extra-secret"), "{http_text}");
    assert!(http_text.contains("application/json"), "{http_text}");
    assert!(http_text.contains("***"), "{http_text}");
    assert_eq!(
        http_transport.on_exceed.lock().unwrap().as_slice(),
        &[OnExceed::KeepPrefix]
    );

    client
        .call(
            2,
            CallRequest::SendRequest(SendParams {
                request_id: grpc_id,
                env,
                body_override: None,
                query_override: None,
                timeout_ms: None,
            }),
        )
        .await;
    let grpc_reply = client.reply(2).await;
    let grpc_text = grpc_reply.to_string();
    assert!(!grpc_text.contains("meta-secret"), "{grpc_text}");
    assert!(!grpc_text.contains("key-secret"), "{grpc_text}");
    assert!(grpc_text.contains("keep-me"), "{grpc_text}");
    assert_eq!(*grpc.last_decode_bytes.lock().await, Some(GRPC_DECODE));

    let err_dir = tempfile::tempdir().unwrap();
    let err_request = Uuid::from_u128(0x51);
    let err_env = environment_id("dev");
    let cols = Arc::new(InMemoryCollectionStore::new());
    cols.upsert(collection(
        Uuid::from_u128(0x52),
        vec![saved_http(err_request)],
    ))
    .unwrap();
    let envs = Arc::new(InMemoryEnvironmentStore::new());
    envs.upsert(dev_env()).unwrap();
    write_config(err_dir.path(), true, &[err_request], &[err_env], &[]);
    let token_slot = Arc::new(Mutex::new(String::new()));
    let transport = Arc::new(Explode {
        token: token_slot.clone(),
    });
    let cache = Arc::new(InMemoryContractCache::new());
    let sender = Arc::new(Sender::new(
        Arc::new(FakeTransport::default()),
        transport,
        Arc::new(StaticTokenSource {
            header: AuthCredentials {
                header_name: "authorization".into(),
                header_value: "Bearer static".into(),
            },
        }),
        cache.clone(),
        Arc::new(SystemBuiltins),
    ));
    let deps = SharedDeps {
        data_dir: err_dir.path().to_path_buf(),
        catalog: Arc::new(Coordinator::new(err_dir.path(), cols, AgentHub::new())),
        sender,
        contract_read: Arc::new(ContractRead::new(Arc::new(FakeTransport::default()), cache)),
        envs,
        history: Arc::new(FileHistoryStore::load(&err_dir.path().join("history")).unwrap()),
    };
    let running = start(deps, Duration::from_secs(45), 8 * 1024 * 1024).await;
    *token_slot.lock().unwrap() = running.token.clone();
    let mut client = Client::connect(&running.socket).await;
    client.hello(&running.token, "cursor").await;
    client.call(1, send_http(err_request, err_env)).await;
    let err = client.reply(1).await;
    let message = err["outcome"]["error"]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!message.contains(&running.token), "{message}");
    assert!(!message.contains("oauth-secret-value"), "{message}");
    assert!(!message.contains("url-secret"), "{message}");
    assert!(!message.contains("user:pw"), "{message}");
    assert!(message.contains("boom"), "{message}");
    let _ = data_dir;
}

struct Explode {
    token: Arc<Mutex<String>>,
}

#[async_trait]
impl HttpTransport for Explode {
    async fn send(
        &self,
        _request: OutboundHttpRequest,
        _opts: HttpCallOptions,
    ) -> Result<HttpResponse, CoreError> {
        let token = self.token.lock().unwrap().clone();
        Err(CoreError::Transport(format!(
            "boom {token} Bearer oauth-secret-value https://user:pw@svc.test/v1?token=url-secret"
        )))
    }
}

mod proxy;
mod recovery;
