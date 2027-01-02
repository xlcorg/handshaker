//! The single owner of the profile lock. Desktop commands and agent calls take
//! their turn here, so checks, commit and notification always happen in order.
use super::{
    history::{self, Preview},
    storage, versions, Outcome, Result as WireResult,
};
use crate::{
    collections::{Collection, CollectionStore},
    env::{Environment, EnvironmentStore},
    error::CoreError,
    mcp::{load_mcp_config, McpConfig},
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, CoreError>;

/// Called once per committed change, before the profile lock is released. Both
/// lists are empty when only the version history changed.
pub trait ChangeSink: Send + Sync {
    fn catalog_changed(&self, changed: Vec<Uuid>, removed: Vec<Uuid>);
}

pub struct Coordinator {
    profile: PathBuf,
    store: Arc<dyn CollectionStore>,
    events: Arc<dyn ChangeSink>,
    lock: Mutex<()>,
}

impl Coordinator {
    pub fn new(
        profile: &Path,
        store: Arc<dyn CollectionStore>,
        events: Arc<dyn ChangeSink>,
    ) -> Self {
        Self {
            profile: profile.to_path_buf(),
            store,
            events,
            lock: Mutex::new(()),
        }
    }

    pub fn store(&self) -> &Arc<dyn CollectionStore> {
        &self.store
    }

    /// Wait for the current writer. Inspection stays available during recovery.
    pub fn lock(&self) -> Profile<'_> {
        Profile {
            owner: self,
            _guard: self.lock.lock().expect("profile lock"),
        }
    }

    /// Start a write or an MCP access. A pending commit outranks every other
    /// problem, because only a restart can resolve it.
    pub fn begin(&self) -> Result<Profile<'_>> {
        let profile = self.lock();
        storage::require_ready(&self.profile.join("collections"))?;
        Ok(profile)
    }
}

/// Exclusive access to one profile. Validate preconditions against the live
/// state after acquiring it. The guard cannot be held across an `.await`.
pub struct Profile<'a> {
    owner: &'a Coordinator,
    _guard: MutexGuard<'a, ()>,
}

impl Profile<'_> {
    pub fn collections(&self) -> &dyn CollectionStore {
        self.owner.store.as_ref()
    }

    pub fn settings(&self) -> Result<McpConfig> {
        load_mcp_config(&self.owner.profile)
    }

    fn publish(&self, outcome: Outcome) -> Value {
        if outcome.committed {
            self.owner
                .events
                .catalog_changed(outcome.changed, outcome.removed);
        }
        outcome.reply
    }

    fn publish_history(&self) {
        self.owner.events.catalog_changed(vec![], vec![]);
    }

    pub fn commit(
        &self,
        before: Vec<Collection>,
        after: Vec<Collection>,
        reason: &str,
    ) -> Result<()> {
        let dir = &self.owner.profile;
        self.publish(history::commit(
            dir,
            self.collections(),
            before,
            after,
            reason,
        )?);
        Ok(())
    }

    /// Returns the numbers of added and updated environments.
    pub fn import(
        &self,
        before: Vec<Collection>,
        after: Vec<Collection>,
        environments: &dyn EnvironmentStore,
        imported: Vec<Environment>,
    ) -> Result<(u32, u32)> {
        let dir = &self.owner.profile;
        let store = self.collections();
        let (outcome, added, updated) =
            history::commit_import(dir, store, before, after, environments, imported)?;
        self.publish(outcome);
        Ok((added, updated))
    }

    pub fn versions(&self) -> Result<Vec<versions::Version>> {
        versions::list(&self.owner.profile)
    }

    pub fn save_version(&self, label: Option<String>) -> Result<Uuid> {
        let live = self.collections().catalog_snapshot();
        let id = versions::save(&self.owner.profile, &live, label)?;
        self.publish_history();
        Ok(id)
    }

    pub fn clear_versions(&self) -> Result<()> {
        versions::clear(&self.owner.profile, || self.publish_history())
    }

    pub fn preview_restore(&self, version: Uuid, env_keys: &BTreeSet<String>) -> Result<Preview> {
        history::preview(&self.owner.profile, self.collections(), version, env_keys)
    }

    pub fn restore(&self, version: Uuid, env_keys: &BTreeSet<String>, token: &str) -> Result<()> {
        let dir = &self.owner.profile;
        self.publish(history::restore(
            dir,
            self.collections(),
            version,
            env_keys,
            token,
        )?);
        Ok(())
    }

    /// Run one agent catalog tool. Cancellation after the commit still publishes it.
    pub fn execute(
        &self,
        config: McpConfig,
        environments: &[Environment],
        tool: &str,
        args: &Value,
        cancelled: &dyn Fn() -> bool,
    ) -> WireResult<Value> {
        let dir = &self.owner.profile;
        let store = self.collections();
        super::execute(dir, store, config, environments, tool, args, cancelled)
            .map(|outcome| self.publish(outcome))
    }
}
