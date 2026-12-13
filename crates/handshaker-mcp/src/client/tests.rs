use super::*;
use handshaker_core::agent::frame::write_frame;
use serde_json::json;
use tokio::io::DuplexStream;
use tokio::task::JoinHandle;

fn pair() -> (Arc<Client>, DuplexStream, JoinHandle<()>) {
    let (stream, peer) = tokio::io::duplex(1024);
    let (jobs, rx) = mpsc::channel(QUEUE);
    let cancelled = Arc::new(Notify::new());
    let task = tokio::spawn(session(stream, Framer::new(), rx, cancelled.clone()));
    let (_, status) = watch::channel(Some(Ok(Link {
        protocol: 2,
        jobs,
        cancelled,
    })));
    let client = Client {
        dir: PathBuf::new(),
        status: OnceLock::from(status),
    };
    (Arc::new(client), peer, task)
}

fn list(client: &Arc<Client>) -> JoinHandle<Answer> {
    let client = client.clone();
    tokio::spawn(async move { client.call(CallRequest::ListRequests {}).await })
}

async fn read(frames: &mut Framer, peer: &mut DuplexStream) -> Value {
    frames
        .next_frame(peer, MAX_FRAME_BYTES)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn deadline_cancels_only_the_expired_call_and_ignores_its_late_reply() {
    let (client, mut peer, _) = pair();
    let mut frames = Framer::new();
    let first = list(&client);
    let id = read(&mut frames, &mut peer).await["id"].clone();
    time::advance(Duration::from_millis(4999)).await;
    assert!(!first.is_finished());
    time::advance(Duration::from_millis(1)).await;
    assert_eq!(
        first.await.unwrap().unwrap_err().code,
        Code::DeadlineExceeded
    );
    assert_eq!(
        read(&mut frames, &mut peer).await,
        json!({"frame":"cancel","id":id})
    );
    let second = list(&client);
    let next = read(&mut frames, &mut peer).await["id"].clone();
    assert_ne!(id, next);
    for number in [id, next.clone()] {
        write_frame(
            &mut peer,
            &json!({"frame":"reply","id":number,
            "outcome":{"status":"ok","reply":{"value":number}}}),
        )
        .await
        .unwrap();
    }
    assert_eq!(second.await.unwrap().unwrap()["value"], next);
}

#[test]
fn send_deadlines_allow_for_the_current_app_settings() {
    let mut call = handshaker_core::agent_wire::SendParams {
        request_id: uuid::Uuid::nil(),
        env: uuid::Uuid::nil(),
        body_override: None,
        query_override: None,
        timeout_ms: None,
    };
    assert_eq!(
        wait_limit(&CallRequest::SendRequest(call.clone())),
        Duration::from_secs(305)
    );
    call.timeout_ms = Some(1);
    assert_eq!(
        wait_limit(&CallRequest::SendRequest(call)),
        Duration::from_millis(5001)
    );
}

#[tokio::test(start_paused = true)]
async fn ping_does_not_extend_idle_but_pong_does() {
    let (_client, mut peer, task) = pair();
    let now = Instant::now();
    let mut frames = Framer::new();
    assert_eq!(read(&mut frames, &mut peer).await, json!({"frame":"ping"}));
    assert_eq!(now.elapsed(), PING);
    write_frame(&mut peer, &json!({"frame":"pong"}))
        .await
        .unwrap();
    tokio::task::yield_now().await;
    time::advance(IDLE - Duration::from_millis(1)).await;
    assert!(!task.is_finished());
    time::advance(Duration::from_millis(1)).await;
    task.await.unwrap();
    assert_eq!(now.elapsed(), PING + IDLE);
}

#[tokio::test(start_paused = true)]
async fn malformed_input_closes_the_session_and_releases_waiters() {
    let (client, mut peer, task) = pair();
    let outstanding = list(&client);
    read(&mut Framer::new(), &mut peer).await;
    peer.write_all(b"no JSON\n").await.unwrap();
    task.await.unwrap();
    assert_eq!(
        outstanding.await.unwrap().unwrap_err().code,
        Code::ConnectionLost
    );
}
