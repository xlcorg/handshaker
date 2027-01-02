//! The blocking catalog transaction survives connection loss once committed.
use super::SharedDeps;
use handshaker_core::{
    agent_wire::{WireError, WireErrorCode as Code},
    catalog::{self, coordinator::Profile},
    mcp::McpConfig,
    CoreError,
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

/// Every agent access starts here: the handshake, each admitted call and catalog
/// transactions. Report a pending commit before reading the settings.
pub(super) fn admit(deps: &SharedDeps) -> Result<(Profile<'_>, McpConfig), WireError> {
    let refused = |err| match err {
        CoreError::RecoveryRequired => catalog::recovery_required(),
        _ => catalog::settings_unreadable(),
    };
    let profile = deps.catalog.begin().map_err(refused)?;
    let config = profile.settings().map_err(refused)?;
    Ok((profile, config))
}

pub(super) async fn execute(
    deps: SharedDeps,
    tool: String,
    args: Value,
) -> Result<Value, WireError> {
    let flag = Arc::new(AtomicBool::new(false));
    let _cancel = Cancel(flag.clone());
    tokio::task::spawn_blocking(move || {
        let (profile, config) = admit(&deps)?;
        profile.execute(
            config.normalized(),
            &deps.envs.list(),
            &tool,
            &args,
            &|| flag.load(Ordering::Acquire),
        )
    })
    .await
    .map_err(|_| WireError::new(Code::Internal, "Catalog processing failed"))?
}
