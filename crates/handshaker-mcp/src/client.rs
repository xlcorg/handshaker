//! One connection manager per stdio service. A call belongs to exactly one
//! generation of the transport. Dropping that session drops all its waiters.
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};

use handshaker_core::{
    agent::frame::{encode_frame, FrameFault, Framer, MAX_FRAME_BYTES},
    agent_wire::{
        Call, CallRequest, ClientFrame, ClientInfo, Outcome, ServerFrame, WireError,
        WireErrorCode as Code,
    },
};
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot, watch, Notify},
    time::{self, Instant, MissedTickBehavior},
};

use crate::transport;

const PING: Duration = Duration::from_secs(15);
const IDLE: Duration = Duration::from_secs(45);
const HANDSHAKE: Duration = Duration::from_secs(5);
const QUEUE: usize = 8;

type Answer = Result<Value, WireError>;

pub(crate) fn error(code: Code, message: &str) -> WireError {
    WireError::new(code, message)
}

pub(crate) fn lost(send: bool) -> WireError {
    error(
        Code::ConnectionLost,
        if send {
            "Lost connection to Handshaker. The request may have been executed."
        } else {
            "Lost connection to Handshaker."
        },
    )
}

fn busy() -> WireError {
    error(Code::Busy, "Too many calls in flight.")
}

fn wait_limit(call: &CallRequest) -> Duration {
    let ms = match call {
        CallRequest::GetRequest { .. } | CallRequest::ListRequests {} => 5_000,
        CallRequest::DescribeMethod { .. } | CallRequest::Catalog { .. } => 305_000,
        CallRequest::SendRequest(p) => p.timeout_ms.unwrap_or(300_000).min(300_000) + 5_000,
    };
    Duration::from_millis(ms)
}

struct Job {
    call: CallRequest,
    answer: oneshot::Sender<Answer>,
}

#[derive(Clone)]
struct Link {
    protocol: u32,
    jobs: mpsc::Sender<Job>,
    cancelled: Arc<Notify>,
}

// rmcp can drop a handler as well as cancelling its token. In either case the
// session must see the closed receiver, even when no further traffic arrives.
struct Waiting {
    rx: oneshot::Receiver<Answer>,
    cancelled: Arc<Notify>,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.rx.close();
        self.cancelled.notify_one();
    }
}

type Status = Option<Result<Link, WireError>>;

pub(crate) struct Client {
    dir: PathBuf,
    status: OnceLock<watch::Receiver<Status>>,
}

impl Client {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            status: OnceLock::new(),
        }
    }

    pub(crate) fn start(&self, client: ClientInfo) {
        self.status.get_or_init(|| {
            let (tx, rx) = watch::channel(None);
            tokio::spawn(supervise(self.dir.clone(), client, tx));
            rx
        });
    }

    pub(crate) async fn call(&self, call: CallRequest) -> Answer {
        let send = matches!(call, CallRequest::SendRequest(_));
        let write = matches!(&call,CallRequest::Catalog{tool,..} if !handshaker_core::catalog::schema::READS.contains(&tool.as_str()));
        let mut state = self
            .status
            .get()
            .expect("started by the MCP handler")
            .clone();
        let link = state
            .wait_for(Option::is_some)
            .await
            .map_err(|_| lost(false))?
            .as_ref()
            .expect("connected or failed")
            .clone()?;
        if matches!(call, CallRequest::Catalog { .. })
            && link.protocol < handshaker_core::agent::frame::CATALOG_PROTOCOL
        {
            return Err(error(
                Code::ProtocolMismatch,
                "Update Handshaker to use catalog tools.",
            ));
        }
        let limit = wait_limit(&call);
        let (answer, rx) = oneshot::channel();
        let mut waiting = Waiting {
            rx,
            cancelled: link.cancelled,
        };
        link.jobs
            .try_send(Job { call, answer })
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => busy(),
                mpsc::error::TrySendError::Closed(_) => lost(false),
            })?;
        match time::timeout(limit, &mut waiting.rx).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) if write=> Err(error(Code::ConnectionLost,"The change may have committed. Reconcile before resubmitting the same operation ID.")),
            Ok(Err(_)) => Err(lost(send)),
            Err(_) => Err(error(
                Code::DeadlineExceeded,
                "Timed out waiting for Handshaker.",
            )),
        }
    }
}

async fn supervise(dir: PathBuf, client: ClientInfo, status: watch::Sender<Status>) {
    let initial = Duration::from_millis(100);
    let mut backoff = initial;
    loop {
        // Calls arriving during a handshake share its eventual result.
        status.send_replace(None);
        let attempt = tokio::select! {
            _ = status.closed() => return,
            result = time::timeout(HANDSHAKE, transport::connect(&dir, &client)) =>
                result.unwrap_or_else(|_| Err(lost(false))),
        };
        match attempt {
            Ok((stream, framer, protocol)) => {
                let (jobs, rx) = mpsc::channel(QUEUE);
                let cancelled = Arc::new(Notify::new());
                status.send_replace(Some(Ok(Link {
                    protocol,
                    jobs,
                    cancelled: cancelled.clone(),
                })));
                tokio::select! {
                    _ = status.closed() => return,
                    _ = session(stream, framer, rx, cancelled) => {}
                }
                // A fresh channel prevents replay of either pending or queued work.
                status.send_replace(Some(Err(lost(false))));
                backoff = initial;
            }
            Err(err) => {
                status.send_replace(Some(Err(err)));
            }
        }
        tokio::select! {
            _ = status.closed() => return,
            _ = time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(2));
    }
}

struct Outgoing {
    call_id: Option<u64>,
    bytes: Vec<u8>,
    written: usize,
}

impl Outgoing {
    fn encode(frame: ClientFrame) -> Result<Self, WireError> {
        let call_id = match &frame {
            ClientFrame::Call(call) => Some(call.id),
            _ => None,
        };
        let bytes = encode_frame(&frame).map_err(|fault| match fault {
            FrameFault::TooLarge => error(
                Code::FrameTooLarge,
                "Call exceeds the 8 MiB IPC frame limit.",
            ),
            _ => error(Code::Internal, "Failed to encode an IPC frame."),
        })?;
        Ok(Self {
            call_id,
            bytes,
            written: 0,
        })
    }
}

async fn session<S>(
    stream: S,
    mut framer: Framer,
    mut jobs: mpsc::Receiver<Job>,
    cancelled: Arc<Notify>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut pending = HashMap::<u64, oneshot::Sender<Answer>>::new();
    let mut out = VecDeque::<Outgoing>::new();
    let mut next_id = 1u64;
    let mut ping = time::interval_at(Instant::now() + PING, PING);
    ping.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut idle = Instant::now() + IDLE;
    loop {
        // Keep partial write offsets outside select: a blocked peer cannot
        // prevent reads, cancellation or idle expiry, or interleave two frames.
        tokio::select! {
            _ = time::sleep_until(idle) => return,
            incoming = framer.next_frame(&mut reader, MAX_FRAME_BYTES) => {
                idle = Instant::now() + IDLE;
                match incoming {
                    Ok(Some(ServerFrame::Pong {})) => {}
                    Ok(Some(ServerFrame::Reply(reply))) => {
                        if let Some(answer) = pending.remove(&reply.id) {
                            let _ = answer.send(match reply.outcome {
                                Outcome::Ok { reply } => Ok(reply),
                                Outcome::Err { error } => Err(error),
                            });
                        }
                    }
                    _ => return,
                }
            }
            _ = cancelled.notified() => {
                let closed: Vec<_> = pending.iter().filter_map(|(&id, tx)| tx.is_closed().then_some(id)).collect();
                for id in closed {
                    pending.remove(&id);
                    if let Some(pos) = out.iter().position(|f| f.call_id == Some(id) && f.written == 0) {
                        out.remove(pos);
                    } else {
                        out.push_back(Outgoing::encode(ClientFrame::Cancel { id }).expect("cancel frame"));
                    }
                }
            }
            _ = ping.tick(), if out.len() < QUEUE => {
                out.push_back(Outgoing::encode(ClientFrame::Ping {}).expect("ping frame"));
            }
            job = jobs.recv() => {
                let Some(Job { call, answer }) = job else { return };
                if answer.is_closed() { continue }
                if pending.len() >= QUEUE || out.len() >= QUEUE {
                    let _ = answer.send(Err(busy()));
                    continue;
                }
                let id = next_id;
                next_id += 1;
                match Outgoing::encode(ClientFrame::Call(Call { id, call })) {
                    Ok(frame) => {
                        pending.insert(id, answer);
                        out.push_back(frame);
                    }
                    Err(err) => { let _ = answer.send(Err(err)); }
                }
            }
            sent = async {
                let frame = out.front().expect("guarded by nonempty queue");
                writer.write(&frame.bytes[frame.written..]).await
            }, if !out.is_empty() => {
                let Ok(n @ 1..) = sent else { return };
                let frame = out.front_mut().unwrap();
                frame.written += n;
                if frame.written == frame.bytes.len() { out.pop_front(); }
            }
        }
    }
}

#[cfg(test)]
mod tests;
