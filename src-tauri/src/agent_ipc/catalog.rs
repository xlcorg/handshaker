//! The blocking catalog transaction survives connection loss once committed.
use super::{AgentHub, SharedDeps};
use handshaker_core::{
    agent_wire::{WireError, WireErrorCode as Code},
    catalog,
    mcp::load_mcp_config,
};
use serde_json::Value;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

struct Cancel(Arc<AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release)
    }
}

pub(super) async fn execute(
    deps: SharedDeps,
    hub: Arc<AgentHub>,
    tool: String,
    args: Value,
) -> Result<Value, WireError> {
    let flag = Arc::new(AtomicBool::new(false));
    let _cancel = Cancel(flag.clone());
    tokio::task::spawn_blocking(move || {
        let _lock = deps.mcp_lock.lock().expect("profile lock");
        catalog::storage::require_ready(&deps.data_dir.join("collections")).map_err(|_| {
            WireError::new(
                Code::Storage,
                "Restart Handshaker to recover the pending catalog change.",
            )
        })?;
        let cfg = load_mcp_config(&deps.data_dir)
            .map_err(|_| WireError::new(Code::ConfigCorrupt, "Cannot read MCP configuration"))?;
        let outcome = catalog::execute(
            &deps.data_dir,
            deps.collections.as_ref(),
            cfg.normalized(),
            &deps.envs.list(),
            &tool,
            &args,
            &|| flag.load(Ordering::Acquire),
        )?;
        if !outcome.changed.is_empty() || !outcome.removed.is_empty() {
            hub.catalog_changed(outcome.changed, outcome.removed);
        }
        Ok(outcome.reply)
    })
    .await
    .map_err(|_| WireError::new(Code::Internal, "Catalog processing failed"))?
}
