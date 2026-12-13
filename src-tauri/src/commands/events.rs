//! Tauri-specta events emitted by the shell.

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri_specta::Event;

use crate::ipc::agent::AgentPresenceSnapshot;

/// Emitted whenever a target's contract has been (re)built (describe / refresh).
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct ContractUpdated {
    /// Stable key identifying the target whose contract just refreshed.
    pub target_key: String,
}

/// A session connected, disconnected, crossed between idle and busy, or MCP
/// config was saved. `snapshot.revision` only increases.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct AgentPresenceChanged {
    pub snapshot: AgentPresenceSnapshot,
}

/// History gained a row. The GUI refetches `history_list` and ignores an older revision.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct HistoryChanged {
    pub revision: u32,
}

/// An agent send finished, but the history file could not store it.
/// The send result was still returned to the agent.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct HistoryRecordFailed {
    pub message: String,
}

/// Payload-free invalidation. The window reads one consistent catalog snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct CatalogChanged {
    pub revision:u64,
    pub changed_ids:Vec<String>,
    pub removed_ids:Vec<String>,
}
