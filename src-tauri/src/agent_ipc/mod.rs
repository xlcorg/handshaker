//! Local Agent IPC server. The desktop app owns the endpoint, the launch token,
//! and every call.

mod catalog;
mod dispatch;
mod frame;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use handshaker_core::agent::endpoint::{self, token_path};
use handshaker_core::agent_wire::{ClientFrame, ServerFrame, Welcome, WireErrorCode};
use handshaker_core::collections::CollectionStore;
use handshaker_core::env::EnvironmentStore;
use handshaker_core::grpc::ContractRead;
use handshaker_core::history::FileHistoryStore;
use handshaker_core::send::Sender;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

use dispatch::{execute, load_limits, send_timeout, CallCtx, CallFail};
use frame::{err_reply, fit_reply, rejected};
use handshaker_core::agent::frame::{
    write_frame, Framer, CATALOG_PROTOCOL, MAX_FRAME_BYTES, PROTOCOL,
};

const SESSION_LIMIT: usize = 4;
const PROCESS_LIMIT: usize = 8;
const IDLE_DEFAULT: Duration = Duration::from_secs(45);

pub use dispatch::LimitsSnap;

/// Plain presence snapshot. The Tauri command and event adapt it at the boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceSnap {
    pub catalog_revision: u64,
    pub revision: u64,
    pub mcp_enabled: bool,
    pub sessions: Vec<SessionSnap>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnap {
    pub session_id: Uuid,
    pub client: String,
    pub in_flight: u32,
}

pub trait AgentSink: Send + Sync {
    fn presence(&self, snap: PresenceSnap);
    fn catalog_changed(&self, _revision: u64, _changed: Vec<Uuid>, _removed: Vec<Uuid>) {}
    fn history_changed(&self, revision: u32);
    fn history_failed(&self, message: String);
}

#[derive(Clone)]
pub struct SharedDeps {
    pub data_dir: PathBuf,
    pub mcp_lock: Arc<Mutex<()>>,
    pub sender: Arc<Sender>,
    pub contract_read: Arc<ContractRead>,
    pub collections: Arc<dyn CollectionStore>,
    pub envs: Arc<dyn EnvironmentStore>,
    pub history: Arc<FileHistoryStore>,
}

pub struct AgentHub {
    inner: Arc<Inner>,
}

struct Inner {
    sessions: Mutex<Table>,
    revision: AtomicU64,
    catalog_revision: AtomicU64,
    sink: Mutex<Option<Arc<dyn AgentSink>>>,
    enabled: Mutex<Arc<dyn Fn() -> bool + Send + Sync>>,
    max_frame: AtomicUsize,
    idle_ms: AtomicU64,
}

struct Table {
    sessions: HashMap<Uuid, Slot>,
    global_in_flight: usize,
}

struct Slot {
    client: String,
    in_flight: HashMap<u64, Arc<Notify>>,
    seen: HashSet<u64>,
}

enum Claim {
    Fresh,
    Duplicate,
    Closed,
}

enum Reserve {
    Ready(Arc<Notify>),
    Busy,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeStatus {
    /// Accept loop is running. This future ends when the listener stops.
    Running,
    /// Another live process already owns the endpoint. Token and socket were left alone.
    AlreadyServed,
}

impl AgentHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Inner {
                sessions: Mutex::new(Table {
                    sessions: HashMap::new(),
                    global_in_flight: 0,
                }),
                revision: AtomicU64::new(0),
                catalog_revision: AtomicU64::new(0),
                sink: Mutex::new(None),
                enabled: Mutex::new(Arc::new(|| false)),
                max_frame: AtomicUsize::new(MAX_FRAME_BYTES),
                idle_ms: AtomicU64::new(IDLE_DEFAULT.as_millis() as u64),
            }),
        })
    }

    pub fn set_sink(&self, sink: Arc<dyn AgentSink>) {
        *self.inner.sink.lock().expect("sink") = Some(sink);
    }

    pub fn set_enabled_reader(&self, reader: Arc<dyn Fn() -> bool + Send + Sync>) {
        *self.inner.enabled.lock().expect("enabled") = reader;
    }

    pub fn set_idle(&self, idle: Duration) {
        self.inner
            .idle_ms
            .store(idle.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn set_max_frame(&self, max: usize) {
        self.inner.max_frame.store(max.max(1), Ordering::Relaxed);
    }

    pub fn presence(&self) -> PresenceSnap {
        let table = self.inner.sessions.lock().expect("sessions");
        PresenceSnap {
            catalog_revision: self.catalog_revision(),
            revision: self.inner.revision.load(Ordering::Acquire),
            mcp_enabled: self.enabled_now(),
            sessions: snaps(&table),
        }
    }

    pub fn emit_presence(&self) {
        let (revision, sessions) = {
            let table = self.inner.sessions.lock().expect("sessions");
            let revision = self.inner.revision.fetch_add(1, Ordering::AcqRel) + 1;
            (revision, snaps(&table))
        };
        self.publish(PresenceSnap {
            catalog_revision: self.catalog_revision(),
            revision,
            mcp_enabled: self.enabled_now(),
            sessions,
        });
    }

    pub fn catalog_revision(&self) -> u64 {
        self.inner.catalog_revision.load(Ordering::Acquire)
    }
    pub fn catalog_changed(&self, changed: Vec<Uuid>, removed: Vec<Uuid>) {
        let rev = self.inner.catalog_revision.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(sink) = self.sink() {
            sink.catalog_changed(rev, changed, removed)
        }
    }
    pub fn history_changed(&self, revision: u32) {
        if let Some(sink) = self.sink() {
            sink.history_changed(revision);
        }
    }

    pub fn history_failed(&self, message: String) {
        if let Some(sink) = self.sink() {
            sink.history_failed(message);
        }
    }

    fn enabled_now(&self) -> bool {
        (self.inner.enabled.lock().expect("enabled"))()
    }

    fn publish(&self, snap: PresenceSnap) {
        if let Some(sink) = self.sink() {
            sink.presence(snap);
        }
    }

    fn sink(&self) -> Option<Arc<dyn AgentSink>> {
        self.inner.sink.lock().expect("sink").clone()
    }

    fn claim(&self, session: Uuid, id: u64) -> Claim {
        let mut table = self.inner.sessions.lock().expect("sessions");
        let Some(slot) = table.sessions.get_mut(&session) else {
            return Claim::Closed;
        };
        if !slot.seen.insert(id) {
            return Claim::Duplicate;
        }
        Claim::Fresh
    }

    fn reserve(&self, session: Uuid, id: u64) -> Reserve {
        let mut table = self.inner.sessions.lock().expect("sessions");
        let global = table.global_in_flight;
        let (notify, crossed) = {
            let Some(slot) = table.sessions.get_mut(&session) else {
                return Reserve::Closed;
            };
            if slot.in_flight.len() >= SESSION_LIMIT || global >= PROCESS_LIMIT {
                return Reserve::Busy;
            }
            let notify = Arc::new(Notify::new());
            let crossed = slot.in_flight.is_empty();
            slot.in_flight.insert(id, notify.clone());
            (notify, crossed)
        };
        table.global_in_flight += 1;
        drop(table);
        if crossed {
            self.emit_presence();
        }
        Reserve::Ready(notify)
    }

    /// `true` when this worker still owns the slot and must send the one reply.
    fn finish_call(&self, session: Uuid, id: u64) -> bool {
        let mut table = self.inner.sessions.lock().expect("sessions");
        let empty = {
            let Some(slot) = table.sessions.get_mut(&session) else {
                return false;
            };
            if slot.in_flight.remove(&id).is_none() {
                return false;
            }
            slot.in_flight.is_empty()
        };
        table.global_in_flight = table.global_in_flight.saturating_sub(1);
        drop(table);
        if empty {
            self.emit_presence();
        }
        true
    }

    fn open_session(&self, id: Uuid, client: String) {
        {
            let mut table = self.inner.sessions.lock().expect("sessions");
            table.sessions.insert(
                id,
                Slot {
                    client,
                    in_flight: HashMap::new(),
                    seen: HashSet::new(),
                },
            );
        }
        self.emit_presence();
    }

    fn close_session(&self, id: Uuid) {
        let notifies = {
            let mut table = self.inner.sessions.lock().expect("sessions");
            let Some(slot) = table.sessions.remove(&id) else {
                return;
            };
            table.global_in_flight = table.global_in_flight.saturating_sub(slot.in_flight.len());
            slot.in_flight.into_values().collect::<Vec<_>>()
        };
        for notify in notifies {
            notify.notify_one();
        }
        self.emit_presence();
    }

    fn cancel(&self, session: Uuid, id: u64) {
        let table = self.inner.sessions.lock().expect("sessions");
        if let Some(notify) = table
            .sessions
            .get(&session)
            .and_then(|slot| slot.in_flight.get(&id))
        {
            notify.notify_one();
        }
    }
}

fn snaps(table: &Table) -> Vec<SessionSnap> {
    let mut sessions: Vec<SessionSnap> = table
        .sessions
        .iter()
        .map(|(id, slot)| SessionSnap {
            session_id: *id,
            client: slot.client.clone(),
            in_flight: u32::try_from(slot.in_flight.len()).unwrap_or(u32::MAX),
        })
        .collect();
    sessions.sort_by_key(|session| session.session_id);
    sessions
}

pub async fn serve(hub: Arc<AgentHub>, deps: SharedDeps) -> ServeStatus {
    let deps_for_reader = deps.clone();
    hub.set_enabled_reader(Arc::new(move || dispatch::mcp_enabled(&deps_for_reader)));
    #[cfg(unix)]
    {
        serve_unix(hub, deps).await
    }
    #[cfg(windows)]
    {
        serve_windows(hub, deps).await
    }
}

#[cfg(unix)]
async fn serve_unix(hub: Arc<AgentHub>, deps: SharedDeps) -> ServeStatus {
    let endpoint = endpoint::agent_endpoint(&deps.data_dir);
    let (listener, _owner) = match bind_socket(&endpoint.socket_path).await {
        Ok(Bind::Serving(listener, owner)) => (listener, owner),
        Ok(Bind::AlreadyServed) => {
            eprintln!(
                "handshaker agent ipc: {} is already served, leaving the running instance",
                endpoint.socket_path.display()
            );
            return ServeStatus::AlreadyServed;
        }
        Err(err) => {
            eprintln!("handshaker agent ipc: bind failed: {err}");
            return ServeStatus::AlreadyServed;
        }
    };
    let token = match publish_token(&deps.data_dir) {
        Ok(token) => token,
        Err(err) => {
            eprintln!("handshaker agent ipc: token write failed: {err}");
            return ServeStatus::AlreadyServed;
        }
    };
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                if !peer_allowed(&stream) {
                    continue;
                }
                let hub = hub.clone();
                let deps = deps.clone();
                let token = token.clone();
                tokio::spawn(async move {
                    run_session(stream, hub, deps, token).await;
                });
            }
            Err(err) => {
                eprintln!("handshaker agent ipc: accept failed: {err}");
                break;
            }
        }
    }
    ServeStatus::Running
}

#[cfg(unix)]
enum Bind {
    Serving(tokio::net::UnixListener, std::fs::File),
    AlreadyServed,
}

#[cfg(unix)]
async fn bind_socket(path: &Path) -> std::io::Result<Bind> {
    use rustix::fs::{flock, FlockOperation};
    use std::io::ErrorKind;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        set_mode(dir, 0o700)?;
    }
    // Keep a stable lock inode for the lifetime of the listener, including
    // stale socket cleanup and token publication. A crash releases the lock.
    let owner = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path.with_extension("lock"))?;
    match flock(&owner, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(rustix::io::Errno::WOULDBLOCK) => return Ok(Bind::AlreadyServed),
        Err(err) => return Err(err.into()),
    }
    // A listener from an older app may not participate in locking. Only
    // remove a socket when connect explicitly reports no listener.
    match tokio::net::UnixStream::connect(path).await {
        Ok(_) => return Ok(Bind::AlreadyServed),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) if err.kind() == ErrorKind::ConnectionRefused => {
            if !path.symlink_metadata()?.file_type().is_socket() {
                return Err(err);
            }
            std::fs::remove_file(path)?;
        }
        Err(err) => return Err(err),
    }
    let listener = tokio::net::UnixListener::bind(path)?;
    set_mode(path, 0o600)?;
    Ok(Bind::Serving(listener, owner))
}

#[cfg(unix)]
fn peer_allowed(stream: &tokio::net::UnixStream) -> bool {
    match stream.peer_cred() {
        Ok(cred) => cred.uid() == endpoint::process_uid(),
        Err(_) => false,
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(windows)]
async fn serve_windows(hub: Arc<AgentHub>, deps: SharedDeps) -> ServeStatus {
    let endpoint = endpoint::agent_endpoint(&deps.data_dir);
    let name = endpoint.pipe_name;
    let server = match handshaker_agent_ipc_win::create_pipe_server(&name, true) {
        Ok(server) => server,
        Err(err) => {
            eprintln!(
                "handshaker agent ipc: pipe already served ({err}), leaving the running instance"
            );
            return ServeStatus::AlreadyServed;
        }
    };
    let token = match publish_token(&deps.data_dir) {
        Ok(token) => token,
        Err(err) => {
            eprintln!("handshaker agent ipc: token write failed: {err}");
            return ServeStatus::AlreadyServed;
        }
    };
    let mut pending = Some(server);
    loop {
        let current = match pending.take() {
            Some(server) => server,
            None => match handshaker_agent_ipc_win::create_pipe_server(&name, false) {
                Ok(server) => server,
                Err(err) => {
                    eprintln!("handshaker agent ipc: pipe instance failed: {err}");
                    break;
                }
            },
        };
        let stream = current.into_inner();
        let connected = stream.connect().await;
        pending = handshaker_agent_ipc_win::create_pipe_server(&name, false).ok();
        match connected {
            Ok(()) => {
                let hub = hub.clone();
                let deps = deps.clone();
                let token = token.clone();
                tokio::spawn(async move {
                    run_session(stream, hub, deps, token).await;
                });
            }
            Err(err) => {
                eprintln!("handshaker agent ipc: pipe connect failed: {err}");
                break;
            }
        }
    }
    ServeStatus::Running
}

fn publish_token(data_dir: &Path) -> std::io::Result<String> {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let path = token_path(data_dir);
    #[cfg(unix)]
    write_private_token(&path, &token)?;
    #[cfg(windows)]
    {
        handshaker_agent_ipc_win::write_private_token_file(&path, token.as_bytes())
            .map_err(|err| std::io::Error::other(err.to_string()))?;
    }
    Ok(token)
}

#[cfg(unix)]
fn write_private_token(path: &Path, token: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_file_name(format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("agent_ipc.token")
    ));
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    set_mode(path, 0o600)?;
    Ok(())
}

async fn run_session<S>(stream: S, hub: Arc<AgentHub>, deps: SharedDeps, token: String)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut read, mut write) = tokio::io::split(stream);
    let max_frame = hub.inner.max_frame.load(Ordering::Relaxed);
    let idle = Duration::from_millis(hub.inner.idle_ms.load(Ordering::Relaxed));
    let mut framer = Framer::new();
    let hello = match tokio::time::timeout(
        idle,
        framer.next_frame::<_, ClientFrame>(&mut read, max_frame),
    )
    .await
    {
        Ok(Ok(Some(ClientFrame::Hello(hello)))) => hello,
        _ => return,
    };
    if !matches!(hello.protocol, PROTOCOL | CATALOG_PROTOCOL) {
        let _ = write_frame(
            &mut write,
            &rejected(
                handshaker_core::agent_wire::WireErrorCode::ProtocolMismatch,
                "Unsupported protocol version",
            ),
        )
        .await;
        return;
    }
    if !tokens_equal(&hello.token, &token) {
        let _ = write_frame(
            &mut write,
            &rejected(
                handshaker_core::agent_wire::WireErrorCode::Unauthorized,
                "Bad token",
            ),
        )
        .await;
        return;
    }
    let limits = match load_limits(&deps, false) {
        Ok(snap) => snap.wire(),
        Err(()) => {
            let _ = write_frame(
                &mut write,
                &rejected(
                    handshaker_core::agent_wire::WireErrorCode::ConfigCorrupt,
                    "MCP config is unreadable",
                ),
            )
            .await;
            return;
        }
    };
    let session_id = Uuid::new_v4();
    let welcome = ServerFrame::Welcome(Welcome {
        protocol: hello.protocol,
        session_id,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        data_dir: deps.data_dir.display().to_string(),
        limits,
    });
    if write_frame(&mut write, &welcome).await.is_err() {
        return;
    }
    hub.open_session(session_id, hello.client.name.clone());
    // Reserve room for each accepted call's single reply. A peer that stops
    // draining replies cannot accumulate unbounded frames by continuing to write.
    let (tx, mut rx) = mpsc::channel::<ServerFrame>(2 * SESSION_LIMIT);
    // Poll these independently. A peer can stop reading mid-reply while still
    // sending cancel, and the idle timer must be able to end a blocked write.
    let incoming = async {
        while let Ok(Ok(Some(frame))) =
            tokio::time::timeout(idle, framer.next_frame(&mut read, max_frame)).await
        {
            if hello.protocol == PROTOCOL {
                if let ClientFrame::Call(ref call) = frame {
                    if matches!(
                        call.call,
                        handshaker_core::agent_wire::CallRequest::Catalog { .. }
                    ) {
                        if tx
                            .send(err_reply(
                                call.id,
                                WireErrorCode::ProtocolMismatch,
                                "Catalog access requires IPC v2",
                            ))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                }
            }
            let dispatch = handle_frame(
                frame,
                &hub,
                &deps,
                session_id,
                &hello.client.name,
                &token,
                &tx,
            );
            if !matches!(tokio::time::timeout(idle, dispatch).await, Ok(true)) {
                break;
            }
        }
    };
    let outgoing = async {
        while let Some(frame) = rx.recv().await {
            if write_frame(&mut write, &fit_reply(frame, max_frame))
                .await
                .is_err()
            {
                break;
            }
        }
    };
    tokio::select! {
        _ = incoming => {}
        _ = outgoing => {}
    }
    hub.close_session(session_id);
}

async fn handle_frame(
    frame: ClientFrame,
    hub: &Arc<AgentHub>,
    deps: &SharedDeps,
    session: Uuid,
    client: &str,
    token: &str,
    tx: &mpsc::Sender<ServerFrame>,
) -> bool {
    let call = match frame {
        ClientFrame::Ping {} => return tx.send(ServerFrame::Pong {}).await.is_ok(),
        ClientFrame::Bye {} | ClientFrame::Hello(_) => return false,
        ClientFrame::Cancel { id } => {
            hub.cancel(session, id);
            return true;
        }
        ClientFrame::Call(call) => call,
    };
    let id = call.id;
    if !matches!(hub.claim(session, id), Claim::Fresh) {
        return false;
    }
    // Let the writer drain a burst of frames before accepting more calls.
    // The session deadline still applies. Cancel and bye need no reply slot.
    let Ok(reply) = tx.clone().reserve_owned().await else {
        return false;
    };
    let include_requests = !matches!(&call.call, handshaker_core::agent_wire::CallRequest::Catalog { .. });
    let snap = match load_limits(deps, include_requests) {
        Ok(snap) => snap,
        Err(()) => {
            reply.send(err_reply(
                id,
                WireErrorCode::ConfigCorrupt,
                "MCP config is unreadable",
            ));
            return true;
        }
    };
    if !snap.enabled {
        reply.send(err_reply(id, WireErrorCode::Disabled, "MCP is off"));
        return true;
    }
    let timeout_ms = match &call.call {
        handshaker_core::agent_wire::CallRequest::SendRequest(params) => {
            match send_timeout(&snap, params.timeout_ms) {
                Ok(ms) => ms,
                Err(fail) => {
                    reply.send(err_reply(id, fail.code, fail.message));
                    return true;
                }
            }
        }
        _ => snap.default_timeout_ms,
    };
    let notify = match hub.reserve(session, id) {
        Reserve::Ready(notify) => notify,
        Reserve::Busy => {
            reply.send(err_reply(
                id,
                WireErrorCode::Busy,
                "Too many calls in flight",
            ));
            return true;
        }
        Reserve::Closed => return false,
    };
    let hub = hub.clone();
    let deps = deps.clone();
    let client = client.to_string();
    let token = token.to_string();
    let request = call.call;
    tokio::spawn(async move {
        let mut guard = ReplyGuard {
            hub: hub.clone(),
            session,
            id,
            reply: Some(reply),
            frame: None,
        };
        if let handshaker_core::agent_wire::CallRequest::Catalog { tool, arguments } = request {
            let result = tokio::select! {
                biased;
                _ = notify.notified() => Err(handshaker_core::agent_wire::WireError::new(WireErrorCode::Cancelled, "Cancelled")),
                value = catalog::execute(deps, hub, tool, arguments) => value,
            };
            guard.frame = Some(match result {
                Ok(value) => frame::ok_reply(id, value),
                Err(error) => ServerFrame::Reply(handshaker_core::agent_wire::Reply {
                    id,
                    outcome: handshaker_core::agent_wire::Outcome::Err { error },
                }),
            });
            return;
        }
        let work = execute(
            CallCtx {
                deps: &deps,
                hub: &hub,
                snap: &snap,
                token: &token,
                client: &client,
                session_id: session,
                timeout_ms,
            },
            request,
        );
        let result = tokio::select! {
            biased;
            _ = notify.notified() => Err(CallFail::new(WireErrorCode::Cancelled, "Cancelled")),
            value = work => value,
        };
        guard.frame = Some(match result {
            Ok(value) => frame::ok_reply(id, value),
            Err(fail) => err_reply(id, fail.code, fail.message),
        });
    });
    true
}

struct ReplyGuard {
    hub: Arc<AgentHub>,
    session: Uuid,
    id: u64,
    reply: Option<mpsc::OwnedPermit<ServerFrame>>,
    frame: Option<ServerFrame>,
}

impl Drop for ReplyGuard {
    fn drop(&mut self) {
        if self.hub.finish_call(self.session, self.id) {
            let frame = self.frame.take().unwrap_or_else(|| {
                err_reply(
                    self.id,
                    handshaker_core::agent_wire::WireErrorCode::Cancelled,
                    "Cancelled",
                )
            });
            self.reply.take().expect("reserved reply").send(frame);
        }
    }
}

#[cfg(test)]
mod tests;

fn tokens_equal(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut diff = left.len() ^ right.len();
    let n = left.len().max(right.len());
    for i in 0..n {
        let a = left.get(i).copied().unwrap_or(0);
        let b = right.get(i).copied().unwrap_or(0);
        diff |= usize::from(a ^ b);
    }
    diff == 0
}
