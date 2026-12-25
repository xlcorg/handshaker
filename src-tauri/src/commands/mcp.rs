//! MCP config IPC. The desktop app is the only writer of `mcp_config.json`;
//! Agent IPC reads the current settings on every tool call.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use handshaker_core::catalog::storage::{bind, execution_keys};
use handshaker_core::collections::Item;
use handshaker_core::error::CoreError;
use handshaker_core::mcp::{environment_id, load_mcp_config, mcp_config_path, store_mcp_config};
use tauri::State;
use uuid::Uuid;

use crate::ipc::error::IpcError;
use crate::ipc::mcp::{
    normalize_mcp_config, McpBinaryPathIpc, McpConfigIpc, McpConfigStateIpc, McpEnvironmentIpc,
};
use crate::state::AppState;

const APP_IDENTIFIER: &str = "dev.handshaker.app";

impl AppState {
    /// Load the config, create the default file when it is missing, and prune
    /// ids that no longer name an environment or a saved request.
    pub fn mcp_config_get_impl(&self) -> Result<McpConfigStateIpc, CoreError> {
        let _guard = self.mcp_lock.lock().expect("mcp config lock");
        handshaker_core::catalog::storage::require_ready(&self.data_dir.join("collections"))?;
        let (env_ids, request_ids, environments) = self.mcp_allowlist_snapshot();
        let path = mcp_config_path(&self.data_dir);
        let missing = !path.exists();
        let loaded = load_mcp_config(&self.data_dir)?;
        let keys = execution_keys(&self.collection_store.catalog_snapshot());
        let mut normalized = normalize_mcp_config(loaded.clone(), &env_ids, &request_ids);
        bind(&mut normalized, &keys);
        if missing || normalized != loaded {
            store_mcp_config(&self.data_dir, &normalized)?;
        }
        let mut config = McpConfigIpc::from_core(&normalized);
        config.execution_revisions =
            Some(keys.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        config.catalog_revision = Some(self.agent.catalog_revision());
        Ok(McpConfigStateIpc {
            config,
            environments,
        })
    }

    /// Normalize `config` against the current stores and replace the file.
    /// The guard is the same `Mutex` style as the other storage fields: taken
    /// for the read-modify-write and released before the command returns.
    pub fn mcp_config_set_impl(&self, config: McpConfigIpc) -> Result<McpConfigIpc, CoreError> {
        let _guard = self.mcp_lock.lock().expect("mcp config lock");
        handshaker_core::catalog::storage::require_ready(&self.data_dir.join("collections"))?;
        let (env_ids, request_ids, _) = self.mcp_allowlist_snapshot();
        if config
            .catalog_revision
            .is_some_and(|r| r != self.agent.catalog_revision())
        {
            return Err(CoreError::InvalidTarget(
                "The catalog changed. Review permissions again.".into(),
            ));
        }
        let keys = execution_keys(&self.collection_store.catalog_snapshot());
        let mut normalized = normalize_mcp_config(config.into_core(), &env_ids, &request_ids);
        if normalized.approvals.is_none() {
            normalized.approvals = Some(
                load_mcp_config(&self.data_dir)?
                    .approvals
                    .unwrap_or_default(),
            );
        }
        bind(&mut normalized, &keys);
        store_mcp_config(&self.data_dir, &normalized)?;
        let mut result = McpConfigIpc::from_core(&normalized);
        result.execution_revisions =
            Some(keys.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        result.catalog_revision = Some(self.agent.catalog_revision());
        Ok(result)
    }

    pub fn mcp_binary_path_impl(&self) -> McpBinaryPathIpc {
        McpBinaryPathIpc {
            path: resolve_mcp_binary(),
            data_dir: self.data_dir.to_string_lossy().into_owned(),
            data_dir_is_default: data_dir_is_default(&self.data_dir),
        }
    }

    fn mcp_allowlist_snapshot(&self) -> (BTreeSet<Uuid>, BTreeSet<Uuid>, Vec<McpEnvironmentIpc>) {
        let environments = self
            .env_store
            .list()
            .into_iter()
            .map(|env| McpEnvironmentIpc {
                id: environment_id(&env.name).to_string(),
                name: env.name,
            })
            .collect::<Vec<_>>();
        let env_ids = environments
            .iter()
            .filter_map(|env| Uuid::parse_str(&env.id).ok())
            .collect();
        let mut request_ids = BTreeSet::new();
        for collection in self.collection_store.list() {
            collect_request_ids(&collection.items, &mut request_ids);
        }
        (env_ids, request_ids, environments)
    }
}

fn collect_request_ids(items: &[Item], ids: &mut BTreeSet<Uuid>) {
    for item in items {
        match item {
            Item::Request(request) => {
                ids.insert(request.id.0);
            }
            Item::Folder(folder) => collect_request_ids(&folder.items, ids),
        }
    }
}

/// Sibling of the running executable when that file exists, otherwise the
/// bare name so the shell searches `PATH`.
pub fn resolve_mcp_binary() -> String {
    std::env::current_exe()
        .ok()
        .map(|exe| resolve_mcp_binary_beside(&exe))
        .unwrap_or_else(|| "handshaker-mcp".to_string())
}

pub fn resolve_mcp_binary_beside(exe: &Path) -> String {
    let Some(dir) = exe.parent() else {
        return "handshaker-mcp".to_string();
    };
    let name = if cfg!(windows) {
        "handshaker-mcp.exe"
    } else {
        "handshaker-mcp"
    };
    let sibling = dir.join(name);
    if sibling.is_file() {
        sibling.to_string_lossy().into_owned()
    } else {
        "handshaker-mcp".to_string()
    }
}

/// Same directory `handshaker-mcp` uses when `--data-dir` is omitted.
pub fn platform_app_data_dir() -> PathBuf {
    data_base().join(APP_IDENTIFIER)
}

fn data_dir_is_default(data_dir: &Path) -> bool {
    same_path(data_dir, &platform_app_data_dir())
}

fn same_path(a: &Path, b: &Path) -> bool {
    fn norm(path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
    }
    norm(a) == norm(b)
}

fn data_base() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"))
    }
    #[cfg(target_os = "macos")]
    {
        return home_dir().join("Library").join("Application Support");
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(xdg);
        }
        home_dir().join(".local").join("share")
    }
}

fn home_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let var = "USERPROFILE";
    #[cfg(not(target_os = "windows"))]
    let var = "HOME";
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Load MCP config, pruning ids that no longer exist and creating the file when missing.
#[tauri::command]
#[specta::specta]
pub async fn mcp_config_get(state: State<'_, AppState>) -> Result<McpConfigStateIpc, IpcError> {
    state.mcp_config_get_impl().map_err(IpcError::from)
}

/// Validate and atomically store MCP config. Returns the normalized config.
#[tauri::command]
#[specta::specta]
pub async fn mcp_config_set(
    state: State<'_, AppState>,
    config: McpConfigIpc,
) -> Result<McpConfigIpc, IpcError> {
    let saved = state.mcp_config_set_impl(config).map_err(IpcError::from)?;
    state.agent.emit_presence();
    Ok(saved)
}

/// Resolve the `handshaker-mcp` binary and the app data directory.
#[tauri::command]
#[specta::specta]
pub async fn mcp_binary_path(state: State<'_, AppState>) -> Result<McpBinaryPathIpc, IpcError> {
    Ok(state.mcp_binary_path_impl())
}

#[cfg(test)]
mod tests {
    use super::*;
    use handshaker_core::auth::SavedAuthConfig;
    use handshaker_core::collections::ids::{CollectionId, ItemId};
    use handshaker_core::collections::template::{GrpcTemplate, RequestTemplate};
    use handshaker_core::collections::{Collection, Folder, Item, SavedRequest};
    use handshaker_core::env::Environment;
    use handshaker_core::mcp::McpConfig;
    use indexmap::IndexMap;

    fn request(id: u128, name: &str) -> Item {
        Item::Request(SavedRequest {
            id: ItemId(Uuid::from_u128(id)),
            name: name.into(),
            last_used_at: None,
            use_count: 0,
            template: RequestTemplate::Grpc(GrpcTemplate {
                address_template: "localhost:50051".into(),
                tls_override: None,
                service: "svc".into(),
                method: "M".into(),
                body_template: "{}".into(),
                metadata: Vec::new(),
                auth: SavedAuthConfig::None,
            }),
        })
    }

    fn collection_with(items: Vec<Item>) -> Collection {
        Collection {
            id: CollectionId(Uuid::from_u128(1)),
            name: "payments".into(),
            items,
            variables: IndexMap::new(),
            auth: SavedAuthConfig::None,
            default_tls: false,
            skip_tls_verify: false,
            pinned: false,
            description: None,
            created_at: 0.0,
            expanded: true,
            links: Vec::new(),
        }
    }

    fn seed(state: &AppState) {
        state
            .env_store
            .upsert(Environment {
                name: "prod".into(),
                variables: IndexMap::new(),
                color: None,
                postman_source: None,
            })
            .unwrap();
        state
            .env_store
            .upsert(Environment {
                name: "stage".into(),
                variables: IndexMap::new(),
                color: None,
                postman_source: None,
            })
            .unwrap();
        let folder = Item::Folder(Folder {
            id: ItemId(Uuid::from_u128(2)),
            name: "v1".into(),
            items: vec![request(10, "Get")],
            expanded: true,
        });
        state
            .collection_store
            .upsert(collection_with(vec![folder, request(11, "List")]))
            .unwrap();
    }

    fn ipc(
        state: &AppState,
        timeout_ms: u32,
        bytes: u32,
        envs: &[&str],
        requests: &[Uuid],
        headers: &[&str],
    ) -> McpConfigIpc {
        McpConfigIpc {
            allow_deletion: false,
            catalog_revision: None,
            execution_revisions: Some(
                execution_keys(&state.collection_store.catalog_snapshot())
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            ),
            enabled: true,
            allowed_env_ids: envs.iter().map(|id| (*id).to_string()).collect(),
            allowed_request_ids: requests.iter().map(ToString::to_string).collect(),
            default_timeout_ms: timeout_ms,
            max_response_bytes: bytes,
            extra_redacted_headers: headers.iter().map(|h| (*h).to_string()).collect(),
        }
    }

    #[test]
    fn mcp_config_set_clamps_prunes_dedupes_and_round_trips() {
        let state = AppState::default();
        seed(&state);
        let prod = environment_id("prod");
        let ghost_env = Uuid::from_u128(99);
        let kept_request = Uuid::from_u128(10);
        let duplicate = kept_request;
        let deleted_request = Uuid::from_u128(77);

        let saved = state
            .mcp_config_set_impl(ipc(
                &state,
                50,
                10,
                &[
                    &prod.to_string(),
                    &prod.to_string(),
                    &ghost_env.to_string(),
                    "not-a-uuid",
                ],
                &[kept_request, duplicate, deleted_request],
                &["  X-Token  ", "x-token", "", "   ", "X-Request-Id"],
            ))
            .unwrap();

        assert!(saved.enabled);
        assert_eq!(saved.allowed_env_ids, vec![prod.to_string()]);
        assert_eq!(saved.allowed_request_ids, vec![kept_request.to_string()]);
        assert_eq!(saved.default_timeout_ms, 1_000);
        assert_eq!(saved.max_response_bytes, 1_024);
        assert_eq!(
            saved.extra_redacted_headers,
            vec!["X-Token".to_string(), "X-Request-Id".to_string()]
        );

        let path = mcp_config_path(&state.data_dir);
        assert!(path.is_file());
        assert!(!PathBuf::from(format!("{}.tmp", path.display())).exists());
        let loaded = load_mcp_config(&state.data_dir).unwrap();
        assert_eq!(
            loaded,
            McpConfig {
                enabled: true,
                allow_deletion: false,
                approvals: Some(
                    execution_keys(&state.collection_store.catalog_snapshot())
                        .into_iter()
                        .filter(|(k, _)| *k == kept_request)
                        .collect()
                ),
                allowed_env_ids: BTreeSet::from([prod]),
                allowed_request_ids: BTreeSet::from([kept_request]),
                default_timeout_ms: 1_000,
                max_response_bytes: 1_024,
                extra_redacted_headers: vec!["X-Token".into(), "X-Request-Id".into()],
            }
        );
        let raw = std::fs::read_to_string(&path).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(doc["schema_version"], 1);
        assert_eq!(doc["data"]["default_timeout_ms"], 1_000);

        let again = state.mcp_config_get_impl().unwrap();
        assert_eq!(again.config, saved);
        let names: Vec<_> = again
            .environments
            .iter()
            .map(|env| env.name.as_str())
            .collect();
        assert_eq!(names, vec!["prod", "stage"]);
        assert_eq!(again.environments[0].id, prod.to_string());
    }

    #[test]
    fn mcp_config_set_clamps_the_upper_bounds() {
        let state = AppState::default();
        let saved = state
            .mcp_config_set_impl(ipc(&state, 500_000, 10_000_000, &[], &[], &[]))
            .unwrap();
        assert_eq!(saved.default_timeout_ms, 300_000);
        assert_eq!(saved.max_response_bytes, 4_194_304);
        assert!(saved.allowed_env_ids.is_empty());
        assert!(saved.extra_redacted_headers.is_empty());
    }

    #[test]
    fn mcp_config_get_creates_the_default_and_prunes_renames_and_deletes() {
        let state = AppState::default();
        seed(&state);
        let path = mcp_config_path(&state.data_dir);
        assert!(!path.exists());

        let created = state.mcp_config_get_impl().unwrap();
        assert!(path.is_file());
        assert!(!created.config.enabled);
        assert!(created.config.allowed_env_ids.is_empty());
        assert_eq!(created.config.default_timeout_ms, 15_000);
        assert_eq!(created.config.max_response_bytes, 65_536);

        let prod = environment_id("prod");
        let request_id = Uuid::from_u128(11);
        state
            .mcp_config_set_impl(ipc(
                &state,
                15_000,
                65_536,
                &[&prod.to_string()],
                &[request_id],
                &[],
            ))
            .unwrap();

        state.env_store.delete("prod").unwrap();
        state
            .env_store
            .upsert(Environment {
                name: "production".into(),
                variables: IndexMap::new(),
                color: None,
                postman_source: None,
            })
            .unwrap();
        state
            .collection_store
            .delete(CollectionId(Uuid::from_u128(1)))
            .unwrap();

        let pruned = state.mcp_config_get_impl().unwrap();
        assert!(
            pruned.config.allowed_env_ids.is_empty(),
            "a rename is a new environment id"
        );
        assert!(pruned.config.allowed_request_ids.is_empty());
        assert!(pruned
            .environments
            .iter()
            .any(|env| env.name == "production"));
        assert!(!pruned
            .environments
            .iter()
            .any(|env| env.id == prod.to_string()));

        let loaded = load_mcp_config(&state.data_dir).unwrap();
        assert!(loaded.allowed_env_ids.is_empty());
        assert!(loaded.allowed_request_ids.is_empty());
    }

    #[test]
    fn sibling_binary_wins_otherwise_the_path_name() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("handshaker");
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(resolve_mcp_binary_beside(&exe), "handshaker-mcp");
        let sibling = dir.path().join(if cfg!(windows) {
            "handshaker-mcp.exe"
        } else {
            "handshaker-mcp"
        });
        std::fs::write(&sibling, b"").unwrap();
        assert_eq!(resolve_mcp_binary_beside(&exe), sibling.to_string_lossy());
    }

    #[test]
    fn a_temp_data_dir_is_not_the_platform_default() {
        let state = AppState::default();
        let info = state.mcp_binary_path_impl();
        assert!(!info.data_dir_is_default);
        assert_eq!(info.data_dir, state.data_dir.to_string_lossy());
        assert!(info.path == "handshaker-mcp" || Path::new(&info.path).is_file());
    }
}
