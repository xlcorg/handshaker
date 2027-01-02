//! Environment IPC commands. See spec §5.1.
//!
//! Each command is a thin `#[tauri::command]` wrapper over an `impl AppState`
//! method. The impl methods are directly unit-testable from `#[tokio::test]`
//! without Tauri's full `State<'_, T>` plumbing — see the `#[cfg(test)]` block
//! at the bottom of this file.

use handshaker_core::env::Environment;
use handshaker_core::error::CoreError;
use handshaker_core::persist::{atomic_write_json, Envelope};
use tauri::State;

use crate::ipc::env::EnvironmentIpc;
use crate::ipc::error::IpcError;
use crate::state::{active_rename_path, AppState};

impl AppState {
    /// Inner logic for `env_list`. Synchronous because the store's `list()` is sync.
    pub fn env_list_impl(&self) -> Vec<EnvironmentIpc> {
        self.env_store.list().into_iter().map(EnvironmentIpc::from).collect()
    }

    /// Inner logic for `env_active_get`. `None` ≡ "No environment".
    pub async fn env_active_get_impl(&self) -> Option<String> {
        self.active_env.read().await.clone()
    }

    /// Inner logic for `env_active_set`. Passing `None` always succeeds.
    /// Passing `Some(name)` errors with `InvalidTarget` if the env does not exist.
    pub async fn env_active_set_impl(&self, name: Option<String>) -> Result<(), CoreError> {
        let mut active = self.active_env.write().await;
        if let Some(ref n) = name {
            if self.env_store.get(n).is_none() {
                return Err(CoreError::InvalidTarget(format!("no such env: `{n}`")));
            }
        }
        self.persist_active_env(name.as_deref())?;
        *active = name;
        Ok(())
    }

    fn persist_active_env(&self, name: Option<&str>) -> Result<(), CoreError> {
        if let Some(path) = &self.active_env_path {
            atomic_write_json(path, &Envelope::new(name))?;
        }
        Ok(())
    }

    /// Inner logic for `env_upsert`. Validation lives in `EnvironmentStore::upsert`.
    pub fn env_upsert_impl(&self, env: Environment) -> Result<(), CoreError> {
        let _profile = self.catalog.begin()?;
        self.env_store.upsert(env)
    }

    pub async fn env_rename_impl(&self, previous: &str, env: Environment) -> Result<(), CoreError> {
        let mut active = self.active_env.write().await;
        let _profile = self.catalog.begin()?;
        // Let the store validate a name conflict without ever selecting its owner.
        if active.as_deref() != Some(previous) || self.env_store.get(&env.name).is_some() {
            return self.env_store.rename(previous, env);
        }
        // Record only the two names. The environment file's atomic replacement
        // determines which name is valid if the process exits between writes.
        let name = env.name.clone();
        let marker = self.active_env_path.as_deref().map(active_rename_path);
        if let Some(path) = &marker {
            atomic_write_json(path, &Envelope::new((previous, &name)))?;
            if let Err(error) = self.persist_active_env(Some(&name)) {
                let _ = std::fs::remove_file(path);
                return Err(error);
            }
        }
        let result = self.env_store.rename(previous, env);
        if result.is_ok() {
            *active = Some(name);
        } else {
            // Retain the marker if restoring the old selection also fails.
            self.persist_active_env(Some(previous))?;
        }
        if let Some(path) = marker {
            let _ = std::fs::remove_file(path);
        }
        result
    }

    /// Inner logic for `env_reorder`. Validation (exact permutation of the
    /// current env set) lives in `EnvironmentStore::reorder`.
    pub fn env_reorder_impl(&self, names: Vec<String>) -> Result<(), CoreError> {
        let _profile = self.catalog.begin()?;
        self.env_store.reorder(&names)
    }

    /// Inner logic for `env_delete`. Rejects if `name` matches the currently
    /// active env (the frontend is expected to switch active first, typically
    /// to `None` ≡ "No environment"). Idempotent for unknown names.
    pub async fn env_delete_impl(&self, name: &str) -> Result<(), CoreError> {
        let active = self.active_env.read().await;
        let _profile = self.catalog.begin()?;
        if active.as_deref() == Some(name) {
            return Err(CoreError::InvalidTarget(format!(
                "cannot delete active env `{name}`; switch first"
            )));
        }
        self.env_store.delete(name)
    }
}

#[tauri::command]
#[specta::specta]
pub async fn env_list(state: State<'_, AppState>) -> Result<Vec<EnvironmentIpc>, IpcError> {
    Ok(state.env_list_impl())
}

#[tauri::command]
#[specta::specta]
pub async fn env_active_get(state: State<'_, AppState>) -> Result<Option<String>, IpcError> {
    Ok(state.env_active_get_impl().await)
}

#[tauri::command]
#[specta::specta]
pub async fn env_active_set(
    state: State<'_, AppState>,
    name: Option<String>,
) -> Result<(), IpcError> {
    state.env_active_set_impl(name).await.map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn env_upsert(state: State<'_, AppState>, env: EnvironmentIpc) -> Result<(), IpcError> {
    state.env_upsert_impl(Environment::from(env)).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn env_rename(
    state: State<'_, AppState>,
    previous: String,
    env: EnvironmentIpc,
) -> Result<(), IpcError> {
    state.env_rename_impl(&previous, env.into()).await.map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn env_delete(state: State<'_, AppState>, name: String) -> Result<(), IpcError> {
    state.env_delete_impl(&name).await.map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn env_reorder(state: State<'_, AppState>, names: Vec<String>) -> Result<(), IpcError> {
    state.env_reorder_impl(names).map_err(IpcError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;
    use std::sync::Arc;

    use handshaker_core::env::in_memory::InMemoryEnvironmentStore;
    use handshaker_core::env::EnvironmentStore;
    use tokio::sync::RwLock;

    /// Build an `AppState` for tests. `active` is the initial active-env value
    /// (`None` ≡ "No environment"); `envs` are pre-inserted into the store.
    fn build_state(envs: &[(&str, &[(&str, &str)])], active: Option<&str>) -> AppState {
        let store = InMemoryEnvironmentStore::new();
        for (name, vars) in envs {
            let mut map = IndexMap::new();
            for (k, v) in *vars {
                map.insert(k.to_string(), v.to_string());
            }
            store
                .upsert(Environment {
                    name: name.to_string(),
                    variables: map,
                    color: None,
                    postman_source: None,
                })
                .unwrap();
        }
        AppState {
            env_store: Arc::new(store),
            active_env: RwLock::new(active.map(|s| s.to_string())),
            ..AppState::default()
        }
    }

    #[tokio::test]
    async fn env_active_get_returns_none_on_fresh_state() {
        let state = AppState::default();
        assert_eq!(state.env_active_get_impl().await, None);
        assert!(state.env_list_impl().is_empty());
    }

    #[tokio::test]
    async fn env_active_set_accepts_none() {
        let state = build_state(&[("prod", &[])], Some("prod"));
        state.env_active_set_impl(None).await.unwrap();
        assert_eq!(state.env_active_get_impl().await, None);
    }

    #[tokio::test]
    async fn env_active_set_accepts_existing_some() {
        let state = build_state(&[("prod", &[])], None);
        state
            .env_active_set_impl(Some("prod".to_string()))
            .await
            .unwrap();
        assert_eq!(state.env_active_get_impl().await, Some("prod".to_string()));
    }

    #[tokio::test]
    async fn env_active_set_rejects_missing_some() {
        let state = AppState::default();
        let err = state
            .env_active_set_impl(Some("ghost".to_string()))
            .await
            .unwrap_err();
        match err {
            CoreError::InvalidTarget(msg) => assert!(msg.contains("ghost")),
            other => panic!("expected InvalidTarget, got {other:?}"),
        }
        assert_eq!(state.env_active_get_impl().await, None);
    }

    #[tokio::test]
    async fn env_rename_active_postman_environment_survives_restart_and_reimport() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("dev.json");
        let paths = [input.to_string_lossy().into_owned()];
        let write_export = |host: &str| {
            let doc = serde_json::json!({
                "id": "workspace-dev",
                "name": "Dev",
                "_postman_variable_scope": "environment",
                "values": [{"key":"host", "value":host}]
            });
            std::fs::write(&input, doc.to_string()).unwrap();
        };
        let state = AppState::load(dir.path()).unwrap();
        write_export("before");
        let preview = state.bundle_import_inspect_impl(&paths).unwrap();
        state.bundle_import_apply_impl(&paths, &preview.fingerprint).unwrap();
        state.env_active_set_impl(Some("Dev".into())).await.unwrap();

        // The editor only knows public fields. Its save must retain the source ID.
        let mut edited = state.env_list_impl().pop().unwrap();
        edited.name = "Local".into();
        edited.color = Some("red".into());
        edited.variables.insert("extra".into(), "kept".into());
        state.env_rename_impl("Dev", edited.into()).await.unwrap();
        assert_eq!(state.env_active_get_impl().await.as_deref(), Some("Local"));
        assert!(!dir.path().join("active_env.rename").exists());
        drop(state);

        let state = AppState::load(dir.path()).unwrap();
        write_export("after");
        let preview = state.bundle_import_inspect_impl(&paths).unwrap();
        assert_eq!(preview.environments_existing, 1);
        assert_eq!(preview.postman[0].name, "Local");
        let applied = state.bundle_import_apply_impl(&paths, &preview.fingerprint).unwrap();
        assert_eq!((applied.environments_added, applied.environments_updated), (0, 1));
        assert_eq!(state.env_active_get_impl().await.as_deref(), Some("Local"));
        assert_eq!(state.env_list_impl().len(), 1);
        let local = state.env_store.get("Local").unwrap();
        assert_eq!(local.variables["host"], "after");
        assert_eq!(local.variables["extra"], "kept");
        assert_eq!(local.color.as_deref(), Some("red"));
    }

    #[tokio::test]
    async fn env_rename_preserves_order_and_leaves_an_unrelated_selection_alone() {
        let state = build_state(&[("a", &[]), ("b", &[]), ("c", &[])], Some("a"));
        let mut env = state.env_store.get("b").unwrap();
        env.name = "local".into();
        state.env_rename_impl("b", env).await.unwrap();
        let names: Vec<_> = state.env_list_impl().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["a", "local", "c"]);
        assert_eq!(state.env_active_get_impl().await.as_deref(), Some("a"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn env_rename_holds_the_selection_before_it_waits_for_the_profile() {
        let state = Arc::new(build_state(&[("dev", &[])], Some("dev")));
        let mut local = state.env_store.get("dev").unwrap();
        local.name = "local".into();
        let (held, holding) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let writer = std::thread::spawn({
            let state = state.clone();
            move || {
                let _profile = state.catalog.begin().unwrap();
                held.send(()).unwrap();
                released.recv().unwrap();
            }
        });
        holding.recv().unwrap();
        let rename = tokio::spawn({
            let state = state.clone();
            async move { state.env_rename_impl("dev", local).await }
        });
        // Nobody can change the selection while the rename waits for its turn.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while state.active_env.try_write().is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(!rename.is_finished());
        assert!(state.env_store.get("local").is_none());
        release.send(()).unwrap();
        writer.join().unwrap();
        rename.await.unwrap().unwrap();
        assert_eq!(state.env_active_get_impl().await.as_deref(), Some("local"));
    }

    #[tokio::test]
    async fn env_writes_advise_a_restart_before_any_other_problem() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let store = build_state(&[("dev", &[]), ("qa", &[])], None).env_store;
        for env in store.list() {
            state.env_upsert_impl(env).unwrap();
        }
        state.env_active_set_impl(Some("dev".into())).await.unwrap();
        let journal =
            handshaker_core::catalog::storage::pending(&dir.path().join("collections"));
        std::fs::write(&journal, "{}").unwrap();
        let taken = store.get("qa").unwrap();
        for result in [
            state.env_upsert_impl(taken.clone()),
            state.env_rename_impl("dev", taken).await,
            state.env_delete_impl("dev").await,
            state.env_reorder_impl(vec!["missing".into()]),
        ] {
            assert!(matches!(result, Err(CoreError::RecoveryRequired)), "{result:?}");
        }
        assert!(!dir.path().join("active_env.rename").exists());
        assert_eq!(state.env_active_get_impl().await.as_deref(), Some("dev"));
        assert_eq!(state.env_list_impl().len(), 2);
    }

    #[tokio::test]
    async fn env_rename_conflict_never_starts_an_active_selection_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = build_state(&[("dev", &[]), ("local", &[])], Some("dev"));
        state.active_env_path = Some(dir.path().join("active_env.json"));
        std::fs::create_dir(dir.path().join("active_env.rename.tmp")).unwrap();
        let taken = state.env_store.get("local").unwrap();
        assert!(matches!(
            state.env_rename_impl("dev", taken).await,
            Err(CoreError::EnvironmentNameTaken)
        ));
        assert!(!dir.path().join("active_env.json").exists());
        assert_eq!(state.env_active_get_impl().await.as_deref(), Some("dev"));
    }

    #[tokio::test]
    async fn env_rename_failed_write_restores_active_name_and_saved_environment() {
        for blocker in ["active_env.rename.tmp", "active_env.json.tmp", "environments.json.tmp"] {
            let dir = tempfile::tempdir().unwrap();
            let state = AppState::load(dir.path()).unwrap();
            let mut env = Environment {
                name: "dev".into(),
                variables: IndexMap::new(),
                color: None,
                postman_source: None,
            };
            state.env_upsert_impl(env.clone()).unwrap();
            state.env_active_set_impl(Some("dev".into())).await.unwrap();
            std::fs::create_dir(dir.path().join(blocker)).unwrap();
            env.name = "local".into();
            assert!(state.env_rename_impl("dev", env).await.is_err());
            assert!(!dir.path().join("active_env.rename").exists());
            assert_eq!(state.env_active_get_impl().await.as_deref(), Some("dev"));
            assert_eq!(state.env_list_impl()[0].name, "dev");
            drop(state);
            let reopened = AppState::load(dir.path()).unwrap();
            assert_eq!(reopened.env_active_get_impl().await.as_deref(), Some("dev"));
            assert_eq!(reopened.env_list_impl()[0].name, "dev");
        }
    }

    #[tokio::test]
    async fn env_delete_rejects_when_target_is_active() {
        let state = build_state(&[("prod", &[("uid", "alpha")])], Some("prod"));
        let err = state.env_delete_impl("prod").await.unwrap_err();
        match err {
            CoreError::InvalidTarget(msg) => {
                assert!(msg.contains("cannot delete active env"));
                assert!(msg.contains("prod"));
            }
            other => panic!("expected InvalidTarget, got {other:?}"),
        }
        // Store is unchanged.
        assert!(state.env_store.get("prod").is_some());
    }

    #[tokio::test]
    async fn env_delete_succeeds_for_inactive() {
        let state = build_state(
            &[("prod", &[("uid", "alpha")]), ("staging", &[])],
            Some("prod"),
        );
        state.env_delete_impl("staging").await.unwrap();
        assert!(state.env_store.get("staging").is_none());
        // active unchanged.
        assert_eq!(state.env_active_get_impl().await, Some("prod".to_string()));
    }

    #[tokio::test]
    async fn env_delete_succeeds_for_only_real_env_when_active_is_none() {
        // active=None and only one real env exists. Deleting that env leaves
        // the store empty, which is a valid terminal state ("No environment").
        let state = build_state(&[("prod", &[])], None);
        state.env_delete_impl("prod").await.unwrap();
        assert!(state.env_list_impl().is_empty());
        assert_eq!(state.env_active_get_impl().await, None);
    }

    #[tokio::test]
    async fn env_reorder_rearranges_list() {
        let state = build_state(&[("a", &[]), ("b", &[]), ("c", &[])], None);
        state
            .env_reorder_impl(vec!["c".into(), "a".into(), "b".into()])
            .unwrap();
        let names: Vec<String> = state.env_list_impl().into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["c", "a", "b"]);
    }

    #[tokio::test]
    async fn env_reorder_rejects_set_mismatch() {
        let state = build_state(&[("a", &[]), ("b", &[])], None);
        assert!(state.env_reorder_impl(vec!["a".into()]).is_err());
        assert!(state
            .env_reorder_impl(vec!["a".into(), "ghost".into()])
            .is_err());
        assert_eq!(state.env_list_impl().len(), 2);
    }
}
