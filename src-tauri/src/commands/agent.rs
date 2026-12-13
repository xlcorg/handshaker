//! Agent presence command and the bridge from the IPC hub to Tauri events.

use std::sync::Arc;

use tauri::{AppHandle, Manager, State};
use tauri_specta::Event;

use crate::agent_ipc::{serve, AgentSink, PresenceSnap, SharedDeps};
use crate::commands::events::{AgentPresenceChanged, HistoryChanged, HistoryRecordFailed};
use crate::ipc::agent::AgentPresenceSnapshot;
use crate::state::AppState;

#[tauri::command]
#[specta::specta]
pub fn agent_presence_get(state: State<'_, AppState>) -> AgentPresenceSnapshot {
    AgentPresenceSnapshot::from(state.agent.presence())
}

struct TauriSink {
    app: AppHandle,
}

impl AgentSink for TauriSink {
    fn presence(&self, snap: PresenceSnap) {
        let _ = AgentPresenceChanged {
            snapshot: AgentPresenceSnapshot::from(snap),
        }
        .emit(&self.app);
    }

    fn catalog_changed(&self, revision: u64, changed: Vec<uuid::Uuid>, removed: Vec<uuid::Uuid>) {
        let _ = super::events::CatalogChanged {
            revision,
            changed_ids: changed.iter().map(ToString::to_string).collect(),
            removed_ids: removed.iter().map(ToString::to_string).collect(),
        }
        .emit(&self.app);
    }

    fn history_changed(&self, revision: u32) {
        let _ = HistoryChanged { revision }.emit(&self.app);
    }

    fn history_failed(&self, message: String) {
        let _ = HistoryRecordFailed { message }.emit(&self.app);
    }
}

/// Start the listener after `app.manage(state)`. A second process for the same
/// data dir logs and returns without touching the socket or the token.
pub fn install(app: &AppHandle) {
    let (hub, deps) = {
        let state = app.state::<AppState>();
        let hub = state.agent.clone();
        let deps = SharedDeps {
            data_dir: state.data_dir.clone(),
            mcp_lock: state.mcp_lock.clone(),
            sender: state.sender.clone(),
            contract_read: state.contract_read.clone(),
            collections: state.collection_store.clone(),
            envs: state.env_store.clone(),
            history: state.history_store.clone(),
        };
        (hub, deps)
    };
    hub.set_sink(Arc::new(TauriSink { app: app.clone() }));
    tauri::async_runtime::spawn(async move {
        let _ = serve(hub, deps).await;
    });
}
