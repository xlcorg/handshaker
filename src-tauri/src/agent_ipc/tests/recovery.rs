//! Guidance during a pending commit, and notification when a caller cancels late.
use super::*;
use handshaker_core::agent::frame::{CATALOG_PROTOCOL, MAX_FRAME_BYTES};
use handshaker_core::agent_wire::{WireError, WireErrorCode};
use handshaker_core::catalog::storage::{pending, Batch, Record};
use handshaker_core::collections::FileCollectionStore;
use serde_json::json;

const RESTART: &str = "Restart Handshaker to recover the pending catalog change.";

fn create(operation: Uuid) -> CallRequest {
    CallRequest::Catalog {
        tool: "create_collection".into(),
        arguments: json!({"operation_id":operation,"collection":{"name":"Agent","items":[]}}),
    }
}

#[tokio::test]
async fn every_agent_entry_reports_recovery_before_settings_and_stale_edits() {
    let built = lab(vec![Ok(text_response("sent", vec![]))], true);
    let dir = built.deps.data_dir.clone();
    let (request, env) = (built.ids.request, built.ids.env);
    let http = built.http.clone();
    let running = start(built.deps, Duration::from_secs(45), MAX_FRAME_BYTES).await;
    let mut client = Client::connect(&running.socket).await;
    client
        .hello_with(CATALOG_PROTOCOL, &running.token, "cursor")
        .await;
    let calls = || {
        [
            CallRequest::ListRequests {},
            CallRequest::GetRequest {
                request_id: request,
            },
            CallRequest::DescribeMethod {
                request_id: Uuid::from_u128(0x12),
                env: None,
            },
            send_http(request, env),
            CallRequest::Catalog {
                tool: "list_collections".into(),
                arguments: json!({}),
            },
            CallRequest::Catalog {
                tool: "edit_collection".into(),
                arguments: json!({
                    "operation_id":Uuid::new_v4(),
                    "collection_id":Uuid::from_u128(0x21),
                    "expected_revision":"0".repeat(64),
                    "operations":[{"op":"set_properties","patch":{"name":"new"}}]
                }),
            },
        ]
    };
    let settings = handshaker_core::mcp::mcp_config_path(&dir);
    let readable = std::fs::read(&settings).unwrap();
    std::fs::create_dir_all(dir.join("collections")).unwrap();
    std::fs::write(pending(&dir.join("collections")), "{}").unwrap();

    // The same pending commit wins over readable, unreadable and disabled settings.
    let mut id = 0;
    let disabled = br#"{"schema_version":1,"data":{"enabled":false}}"#;
    for content in [readable.as_slice(), b"{", disabled] {
        std::fs::write(&settings, content).unwrap();
        for call in calls() {
            id += 1;
            client.call(id, call).await;
            let error = client.reply(id).await["outcome"]["error"].clone();
            assert_eq!(error["code"], "Storage", "{error}");
            assert_eq!(error["message"], RESTART);
        }
        let mut late = Client::connect(&running.socket).await;
        let rejected = late.hello(&running.token, "late").await;
        assert_eq!(rejected["frame"], "rejected");
        assert_eq!(rejected["error"]["code"], "Storage");
        assert_eq!(rejected["error"]["message"], RESTART);
    }

    std::fs::remove_file(pending(&dir.join("collections"))).unwrap();
    std::fs::write(&settings, "{ private").unwrap();
    for call in calls() {
        id += 1;
        client.call(id, call).await;
        let error = client.reply(id).await["outcome"]["error"].clone();
        assert_eq!(error["code"], "ConfigCorrupt", "{error}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("Check mcp_config.json"), "{message}");
        assert!(!message.contains("private"));
    }
    let mut late = Client::connect(&running.socket).await;
    let rejected = late.hello(&running.token, "late").await;
    assert_eq!(rejected["error"]["code"], "ConfigCorrupt");

    // The established session works again. Only the stale edit still fails.
    std::fs::write(&settings, readable).unwrap();
    assert!(
        http.on_exceed.lock().unwrap().is_empty(),
        "nothing was sent"
    );
    for (i, call) in calls().into_iter().enumerate() {
        id += 1;
        client.call(id, call).await;
        let reply = client.reply(id).await;
        if i < 5 {
            assert_eq!(reply["outcome"]["status"], "ok", "{reply}");
            continue;
        }
        let error = &reply["outcome"]["error"];
        assert_eq!(error["code"], "Conflict", "{reply}");
        let next = error["next_action"].as_str().unwrap();
        assert!(next.contains("Read get_collection again"), "{next}");
    }
    assert!(running.sink.catalog.lock().unwrap().is_empty());
}

/// Pauses after the batch is durable, before the coordinator can notify anyone.
struct PausedStore {
    inner: FileCollectionStore,
    committed: Arc<AtomicUsize>,
    resume: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl CollectionStore for PausedStore {
    fn catalog_snapshot(&self) -> Vec<Record> {
        self.inner.catalog_snapshot()
    }
    fn commit_catalog(&self, batch: Batch, cancelled: &dyn Fn() -> bool) -> Result<(), WireError> {
        self.inner.commit_catalog(batch, cancelled)?;
        self.committed.fetch_add(1, Ordering::SeqCst);
        let _ = self.resume.lock().unwrap().recv();
        assert!(cancelled());
        Ok(())
    }
    fn list(&self) -> Vec<Collection> {
        self.inner.list()
    }
    fn get(&self, id: CollectionId) -> Option<Collection> {
        self.inner.get(id)
    }
    fn upsert(&self, collection: Collection) -> Result<(), CoreError> {
        self.inner.upsert(collection)
    }
    fn delete(&self, id: CollectionId) -> Result<(), CoreError> {
        self.inner.delete(id)
    }
}

#[tokio::test]
async fn a_change_that_commits_despite_cancellation_notifies_once() {
    let mut built = lab(vec![], false);
    let dir = built.deps.data_dir.clone();
    let committed = Arc::new(AtomicUsize::new(0));
    let (release, resume) = std::sync::mpsc::channel();
    let store = Arc::new(PausedStore {
        inner: FileCollectionStore::load(dir.join("collections")).unwrap(),
        committed: committed.clone(),
        resume: Mutex::new(resume),
    });
    built.deps.catalog = Arc::new(Coordinator::new(&dir, store.clone(), AgentHub::new()));
    let running = start(built.deps, Duration::from_secs(45), MAX_FRAME_BYTES).await;
    let mut client = Client::connect(&running.socket).await;
    client
        .hello_with(CATALOG_PROTOCOL, &running.token, "cursor")
        .await;
    let operation = Uuid::new_v4();
    client.call(1, create(operation)).await;
    wait_count(&committed, 1).await;
    client.send(&ClientFrame::Cancel { id: 1 }).await;
    let reply = client.reply(1).await;
    let code = serde_json::to_value(WireErrorCode::Cancelled).unwrap();
    assert_eq!(reply["outcome"]["error"]["code"], code);
    assert!(running.sink.catalog.lock().unwrap().is_empty());
    drop(release);

    // The retry waits for the first transaction, then returns its receipt.
    client.call(2, create(operation)).await;
    let reply = client.reply(2).await;
    assert_eq!(reply["outcome"]["reply"]["status"], "committed", "{reply}");
    let id = store.list()[0].id.0;
    let events = running.sink.catalog.lock().unwrap().clone();
    assert_eq!(events, [(1, vec![id], vec![])]);
    assert_eq!(committed.load(Ordering::SeqCst), 1);
}
