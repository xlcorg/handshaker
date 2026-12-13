//! Agent presence crossing the Tauri boundary. The session table lives in
//! `agent_ipc`; these are the shapes the GUI reads.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::agent_ipc::PresenceSnap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AgentPresenceSnapshot {
    pub catalog_revision:u64,
    /// Monotonic. A slower snapshot must not overwrite a newer event.
    pub revision: u64,
    pub mcp_enabled: bool,
    pub sessions: Vec<AgentSessionSnap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AgentSessionSnap {
    pub session_id: String,
    pub client: String,
    pub in_flight: u32,
}

impl From<PresenceSnap> for AgentPresenceSnapshot {
    fn from(snap: PresenceSnap) -> Self {
        Self {
            revision: snap.revision,
            catalog_revision:snap.catalog_revision,
            mcp_enabled: snap.mcp_enabled,
            sessions: snap
                .sessions
                .into_iter()
                .map(|session| AgentSessionSnap {
                    session_id: session.session_id.to_string(),
                    client: session.client,
                    in_flight: session.in_flight,
                })
                .collect(),
        }
    }
}
