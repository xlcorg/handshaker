//! Tauri-side app state. Fields land per plans #2-#6.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::agent_ipc::AgentHub;

use handshaker_core::auth::oauth2::Oauth2TokenProvider;
use handshaker_core::auth::TokenSource;
use handshaker_core::catalog::coordinator::Coordinator;
use handshaker_core::collections::{CollectionStore, FileCollectionStore, InMemoryCollectionStore};
use handshaker_core::env::file_store::FileEnvironmentStore;
use handshaker_core::env::in_memory::InMemoryEnvironmentStore;
use handshaker_core::env::EnvironmentStore;
use handshaker_core::error::CoreError;
use handshaker_core::grpc::{
    ContractCache, ContractRead, FileContractCache, InMemoryContractCache, TonicTransport,
};
use handshaker_core::history::FileHistoryStore;
use handshaker_core::persist::{atomic_write_json, read_json_or_recover, Envelope};
use handshaker_core::send::Sender;
use handshaker_core::stream::StreamRegistry;
use handshaker_core::ui_state::FileUiStateStore;
use tokio::sync::{Notify, RwLock};

/// Per-request cancel registry: `request_id` → `Notify` fired by `grpc_cancel`.
/// std `Mutex` — locked only for insert/remove/lookup, never across `.await`.
pub type InFlight = Mutex<HashMap<String, Arc<Notify>>>;

pub(crate) fn active_rename_path(selection: &Path) -> PathBuf {
    selection.with_extension("rename")
}

/// Process-unique suffix for the throwaway `default()` ui-state dir. Combines the
/// pid with a monotonic counter so concurrent `default()` instances never collide.
fn unique_temp_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!("{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

pub struct AppState {
    /// Environment store. Cold boot: empty.
    pub env_store: Arc<dyn EnvironmentStore>,
    /// Active environment name; `None` ≡ "No environment" (Postman-style).
    pub active_env: RwLock<Option<String>>,
    /// Where the active-env selection is persisted. `None` ≡ in-memory only
    /// (`default()` / unit tests); `Some(path)` ≡ write-through to that file.
    pub active_env_path: Option<std::path::PathBuf>,
    /// Collection store (plan #6). Cold boot: empty.
    pub collection_store: Arc<dyn CollectionStore>,
    /// Descriptor/contract cache. File-backed in `load` (persists across restarts, B7);
    /// in-memory under `default()`.
    pub contract_cache: Arc<dyn ContractCache>,
    /// Persisted UI state (sort key + active request). File-backed
    /// in `load`; under `default()` it points at a throwaway unique temp dir (the
    /// store has no in-memory variant, so isolation per-instance is the next best
    /// thing for tests).
    pub ui_state_store: Arc<FileUiStateStore>,
    pub history_store: Arc<FileHistoryStore>,
    /// In-flight gRPC requests: `request_id` → cancellation `Notify`.
    pub in_flight: InFlight,
    /// OAuth2 client-credentials token cache + HTTP client (session-lived).
    /// `Arc`-shared: Get token and the `sender` both use it as the `TokenSource`.
    pub oauth2_provider: Arc<Oauth2TokenProvider>,
    /// The core Send spine, constructed once per session with the real adapters
    /// (tonic transport, session token cache, contract cache, system builtins).
    /// `grpc_send` is an adapter over this — it never orchestrates the spine itself.
    pub sender: Arc<Sender>,
    pub contract_read: Arc<ContractRead>,
    /// Open and finished **Stream calls** with their Stream stores, keyed by
    /// `request_id` (ADR-0002: the registry is core's; the app state only holds it).
    /// `grpc_cancel` falls through to it after `in_flight`; `stream_release` frees.
    pub streams: Arc<StreamRegistry>,
    /// Files quarantined as corrupt during startup `load` (each moved to `<name>.corrupt`).
    /// Drained once by the frontend (`startup_recovery_take`) to show a recovery notice.
    pub recovered: Mutex<Vec<String>>,
    /// Handshaker data directory. `mcp_config.json` lives here, next to the other stores.
    pub data_dir: PathBuf,
    /// Serializes profile reads and writes for desktop commands and agents, then
    /// notifies both. Shares [`Self::collection_store`]. Acquire `active_env` first
    /// when an operation needs both.
    pub catalog: Arc<Coordinator>,
    /// Agent IPC sessions for this process. The listener starts from `setup`.
    pub agent: Arc<AgentHub>,
}

/// The desktop app's `Sender`. Same production wiring the MCP server uses.
fn build_sender(
    oauth2_provider: &Arc<Oauth2TokenProvider>,
    contract_cache: &Arc<dyn ContractCache>,
) -> Result<Arc<Sender>, CoreError> {
    let tokens: Arc<dyn TokenSource> = oauth2_provider.clone();
    Ok(Arc::new(Sender::production(tokens, contract_cache.clone(), env!("CARGO_PKG_VERSION"))?))
}

fn build_contract_read(contract_cache: &Arc<dyn ContractCache>) -> Arc<ContractRead> {
    Arc::new(ContractRead::new(Arc::new(TonicTransport::new()), contract_cache.clone()))
}

impl Default for AppState {
    fn default() -> Self {
        // `FileUiStateStore` has no in-memory variant, so isolate each `default()`
        // instance behind a unique throwaway dir under the OS temp dir. The dir is
        // created lazily on first `set`; tests only need read-after-write isolation.
        let ui_dir = std::env::temp_dir().join(format!("handshaker-ui-state-{}", unique_temp_suffix()));
        let history_dir =
            std::env::temp_dir().join(format!("handshaker-history-{}", unique_temp_suffix()));
        let data_dir = std::env::temp_dir().join(format!("handshaker-mcp-{}", unique_temp_suffix()));
        let collection_store = Arc::new(InMemoryCollectionStore::new());
        let agent = AgentHub::new();
        let catalog = Arc::new(Coordinator::new(&data_dir, collection_store.clone(), agent.clone()));
        let contract_cache: Arc<dyn ContractCache> = Arc::new(InMemoryContractCache::new());
        let oauth2_provider = Arc::new(Oauth2TokenProvider::new());
        let sender = build_sender(&oauth2_provider, &contract_cache).expect("build sender");
        let contract_read = build_contract_read(&contract_cache);
        Self {
            env_store: Arc::new(InMemoryEnvironmentStore::new()),
            active_env: RwLock::new(None),
            active_env_path: None,
            collection_store,
            contract_cache,
            ui_state_store: Arc::new(
                FileUiStateStore::load(&ui_dir).expect("temp ui-state store load"),
            ),
            history_store: Arc::new(
                FileHistoryStore::load(&history_dir).expect("temp history store load"),
            ),
            in_flight: Mutex::new(HashMap::new()),
            oauth2_provider,
            sender,
            contract_read,
            streams: Arc::new(StreamRegistry::new()),
            recovered: Mutex::new(Vec::new()),
            data_dir,
            catalog,
            agent,
        }
    }
}

impl AppState {
    /// Drain the list of files quarantined during startup `load`. Returns each only
    /// once so the recovery notice shows a single time per launch.
    pub fn take_recovered(&self) -> Vec<String> {
        std::mem::take(&mut *self.recovered.lock().expect("recovered lock poisoned"))
    }

    pub fn load(data_dir: &Path) -> Result<Self, CoreError> {
        // Catalog recovery may also complete a mixed import's environment file.
        let collection_store = FileCollectionStore::load(data_dir.join("collections"))?;
        let environment_file = data_dir.join("environments.json");
        let env_store = FileEnvironmentStore::load(environment_file)?;
        // Bind legacy execution approvals before any UI or agent can change a template.
        if let Ok(mut config) = handshaker_core::mcp::load_mcp_config(data_dir) {
            if config.approvals.is_none() && !config.allowed_request_ids.is_empty() {
                use handshaker_core::catalog::storage::{bind, execution_keys};
                bind(&mut config, &execution_keys(&collection_store.catalog_snapshot()));
                handshaker_core::mcp::store_mcp_config(data_dir, &config)?;
            }
        }
        let ui_state_store = FileUiStateStore::load(data_dir)?;
        let history_store = FileHistoryStore::load(&data_dir.join("history"))?;

        // Restore the persisted active-env selection, validating it against the
        // store: a dangling pointer (env deleted out-of-band) collapses to None. A
        // corrupt active_env.json is quarantined rather than bricking startup.
        let active_env_path = data_dir.join("active_env.json");
        let mut active_recovered: Vec<std::path::PathBuf> = Vec::new();
        let mut persisted: Option<String> =
            read_json_or_recover(&active_env_path, &mut active_recovered)?;
        let marker = active_rename_path(&active_env_path);
        let pending: Option<(String, String)> = read_json_or_recover(&marker, &mut active_recovered)?;
        if let Some((previous, next)) = pending {
            // Only a dangling selection matching this rename needs repair. Keep
            // a completed rename, a later selection or an explicit deselection.
            if persisted.as_deref() == Some(next.as_str())
                && env_store.get(&next).is_none()
                && env_store.get(&previous).is_some()
            {
                atomic_write_json(&active_env_path, &Envelope::new(&previous))?;
                persisted = Some(previous);
            }
            let _ = std::fs::remove_file(marker);
        }
        let validated = match persisted {
            Some(name) if env_store.get(&name).is_some() => Some(name),
            _ => None,
        };

        // Collect every file quarantined during load so the UI can notify once.
        let recovered: Vec<String> = env_store
            .recovered_files()
            .iter()
            .chain(collection_store.recovered_files())
            .chain(ui_state_store.recovered_files())
            .chain(history_store.recovered_files())
            .chain(active_recovered.iter())
            .map(|p| p.display().to_string())
            .collect();

        let collection_store = Arc::new(collection_store);
        let agent = AgentHub::new();
        let catalog = Arc::new(Coordinator::new(data_dir, collection_store.clone(), agent.clone()));

        let contract_cache: Arc<dyn ContractCache> =
            Arc::new(FileContractCache::load(data_dir.join("contracts"))?);
        let oauth2_provider = Arc::new(Oauth2TokenProvider::new());
        let sender = build_sender(&oauth2_provider, &contract_cache)?;
        let contract_read = build_contract_read(&contract_cache);
        Ok(Self {
            env_store: Arc::new(env_store),
            active_env: RwLock::new(validated),
            active_env_path: Some(active_env_path),
            collection_store,
            contract_cache,
            ui_state_store: Arc::new(ui_state_store),
            history_store: Arc::new(history_store),
            in_flight: Mutex::new(HashMap::new()),
            oauth2_provider,
            sender,
            contract_read,
            streams: Arc::new(StreamRegistry::new()),
            recovered: Mutex::new(recovered),
            data_dir: data_dir.to_path_buf(),
            catalog,
            agent,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handshaker_core::env::Environment;

    #[tokio::test]
    async fn active_env_persists_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        state
            .env_store
            .upsert(Environment { name: "prod".into(), variables: Default::default(), color: None, postman_source: None })
            .unwrap();
        state.env_active_set_impl(Some("prod".into())).await.unwrap();

        // Simulate a restart.
        drop(state);
        let state2 = AppState::load(dir.path()).unwrap();
        assert_eq!(state2.env_active_get_impl().await, Some("prod".to_string()));
    }

    #[tokio::test]
    async fn active_env_rename_recovers_at_each_write_boundary_and_ignores_stale_markers() {
        use handshaker_core::persist::read_json;

        for (stored_name, selection, expected) in [
            ("dev", Some("dev"), Some("dev")),       // marker only
            ("dev", Some("local"), Some("dev")),     // selection changed
            ("local", Some("local"), Some("local")), // both files changed
            ("dev", Some("qa"), Some("qa")),         // later selection
            ("dev", None, None),                     // explicit deselection
        ] {
            let dir = tempfile::tempdir().unwrap();
            let selection_path = dir.path().join("active_env.json");
            let marker = active_rename_path(&selection_path);
            let envs = FileEnvironmentStore::load(dir.path().join("environments.json")).unwrap();
            for name in [stored_name, "qa"] {
                envs.upsert(Environment {
                    name: name.into(),
                    variables: Default::default(),
                    color: None,
                    postman_source: None,
                })
                .unwrap();
            }
            atomic_write_json(&marker, &Envelope::new(("dev", "local"))).unwrap();
            atomic_write_json(&selection_path, &Envelope::new(selection)).unwrap();

            let state = AppState::load(dir.path()).unwrap();
            assert_eq!(state.env_active_get_impl().await.as_deref(), expected);
            let saved: Option<String> = read_json(&selection_path).unwrap();
            assert_eq!(saved.as_deref(), expected);
            assert!(!marker.exists());
        }
    }

    #[tokio::test]
    async fn active_env_rename_marker_never_replaces_a_corrupt_selection() {
        let dir = tempfile::tempdir().unwrap();
        let selection = dir.path().join("active_env.json");
        let marker = active_rename_path(&selection);
        std::fs::write(&selection, b"broken").unwrap();
        atomic_write_json(&marker, &Envelope::new(("dev", "local"))).unwrap();
        let state = AppState::load(dir.path()).unwrap();
        assert_eq!(state.env_active_get_impl().await, None);
        assert!(!marker.exists());
        assert!(state.take_recovered()[0].contains("active_env.json.corrupt"));
    }

    #[tokio::test]
    async fn load_recovers_corrupt_files_and_reports_them_once() {
        let dir = tempfile::tempdir().unwrap();
        // A corrupt environments.json would otherwise brick startup.
        std::fs::write(dir.path().join("environments.json"), b"{ not valid json").unwrap();

        let state = AppState::load(dir.path()).unwrap(); // must NOT panic/err
        let recovered = state.take_recovered();
        assert_eq!(recovered.len(), 1, "the quarantined file is reported");
        assert!(recovered[0].contains("environments.json"));
        // Draining is one-shot so the UI only notifies once.
        assert!(state.take_recovered().is_empty());
    }

    #[test]
    fn load_reports_a_corrupt_history_body_once() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("history");
        std::fs::create_dir_all(&history).unwrap();
        std::fs::write(history.join("00000000-0000-0000-0000-000000000009.json"), b"{ torn").unwrap();

        let state = AppState::load(dir.path()).unwrap();
        let recovered = state.take_recovered();
        assert_eq!(recovered.len(), 1);
        assert!(recovered[0].contains("history"));
        assert!(state.take_recovered().is_empty());
        assert!(state.history_store.list().rows.is_empty());
    }

    #[test]
    fn recorded_call_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let record = crate::ipc::history::tests::record();
        let state = AppState::load(dir.path()).unwrap();
        state.history_store.append(record.clone()).unwrap();

        drop(state);
        let state2 = AppState::load(dir.path()).unwrap();
        let ids: Vec<_> = state2.history_store.list().rows.into_iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![record.id]);
        assert_eq!(state2.history_store.get(record.id).unwrap(), Some(record));
        assert!(state2.take_recovered().is_empty());
    }

    #[test]
    fn history_clear_leaves_the_other_stores() {
        let dir = tempfile::tempdir().unwrap();
        let record = crate::ipc::history::tests::record();
        let state = AppState::load(dir.path()).unwrap();
        state
            .env_store
            .upsert(Environment { name: "prod".into(), variables: Default::default(), color: None, postman_source: None })
            .unwrap();
        state.history_store.append(record).unwrap();
        state.history_store.clear().unwrap();

        drop(state);
        let state2 = AppState::load(dir.path()).unwrap();
        assert!(state2.history_store.list().rows.is_empty());
        assert_eq!(
            state2.env_store.list(),
            vec![Environment { name: "prod".into(), variables: Default::default(), color: None, postman_source: None }]
        );
        assert!(dir.path().join("contracts").is_dir());
        assert!(!dir.path().join("history").exists());
        assert!(!dir.path().join("history.clearing").exists());
    }

    #[tokio::test]
    async fn stale_active_env_is_dropped_on_reload() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        state
            .env_store
            .upsert(Environment { name: "prod".into(), variables: Default::default(), color: None, postman_source: None })
            .unwrap();
        state.env_active_set_impl(Some("prod".into())).await.unwrap();
        // Env vanishes out-of-band (bypassing the active-delete guard).
        state.env_store.delete("prod").unwrap();

        drop(state);
        let state2 = AppState::load(dir.path()).unwrap();
        assert_eq!(state2.env_active_get_impl().await, None);
    }

    #[test]
    fn default_has_empty_in_flight_registry() {
        let s = AppState::default();
        assert!(s.in_flight.lock().unwrap().is_empty());
    }

    #[test]
    fn load_uses_file_backed_contract_cache_under_contracts_dir() {
        use handshaker_core::grpc::ContractKey;
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();

        // the cache directory is created on load
        assert!(dir.path().join("contracts").is_dir());
        // cold cache: nothing cached yet
        let k = ContractKey { address: "h:1".into(), tls: false };
        assert!(state.contract_cache.get(&k).is_none());
    }
}
