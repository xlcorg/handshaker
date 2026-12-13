//! Desktop collection history. Only metadata and summaries leave the profile.
use crate::{ipc::error::IpcError, state::AppState};
use handshaker_core::{
    catalog::{history, storage, versions},
    CoreError,
};
use serde::Serialize;
use specta::Type;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use tauri::State;
use uuid::Uuid;

#[derive(Type, Serialize)]
pub struct VersionTargetIpc {
    id: String,
    name: String,
    missing: bool,
}

#[derive(Type, Serialize)]
pub struct CollectionVersionIpc {
    id: String,
    created_at_ms: u64,
    actor: String,
    reason: String,
    label: Option<String>,
    kind: String,
    bytes: u64,
    targets: Vec<VersionTargetIpc>,
    counts: BTreeMap<String, usize>,
    parent_id: Option<String>,
    current: bool,
    working_changes: bool,
}

#[derive(Type, Serialize)]
pub struct VersionChangeIpc {
    kind: String,
    name: String,
}

#[derive(Type, Serialize)]
pub struct RestorePreviewIpc {
    token: String,
    targets: Vec<VersionTargetIpc>,
    counts: BTreeMap<String, usize>,
    changes: Vec<VersionChangeIpc>,
    missing_variables: Vec<String>,
    protected_changes: bool,
    unchanged: bool,
    reset: bool,
}

fn id(value: &str) -> Result<Uuid, CoreError> {
    Uuid::parse_str(value)
        .map_err(|_| CoreError::InvalidTarget("Invalid history selection.".into()))
}

fn list(state: &AppState) -> Result<Vec<CollectionVersionIpc>, CoreError> {
    let dir = &state.data_dir;
    let live = state.collection_store.catalog_snapshot();
    let mut entries = Vec::new();
    for version in versions::list(dir)? {
        let working_changes = version.has_working_changes(&live);
        entries.push(CollectionVersionIpc {
            id: version.id.to_string(),
            created_at_ms: version.created_at_ms,
            actor: version.actor,
            reason: version.reason,
            label: version.label,
            kind: version.kind,
            bytes: version.bytes,
            parent_id: version.parent_id.map(|id| id.to_string()),
            current: version.current,
            working_changes,
            targets: version
                .targets
                .into_iter()
                .map(|t| VersionTargetIpc {
                    id: t.id.to_string(),
                    name: t.name,
                    missing: t.after.is_none(),
                })
                .collect(),
            counts: version.counts,
        });
    }
    Ok(entries)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_versions(
    state: State<'_, AppState>,
) -> Result<Vec<CollectionVersionIpc>, IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    list(&state).map_err(Into::into)
}

#[tauri::command]
#[specta::specta]
pub async fn save_collection_version(
    state: State<'_, AppState>,
    label: Option<String>,
) -> Result<String, IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    storage::require_ready(&state.data_dir.join("collections"))?;
    if label
        .as_ref()
        .is_some_and(|s| s.chars().count() > 100 || s.chars().any(char::is_control))
    {
        return Err(
            CoreError::InvalidTarget("Use a single line of up to 100 characters.".into()).into(),
        );
    }
    let live = state.collection_store.catalog_snapshot();
    Ok(versions::save(&state.data_dir, &live, label)?.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn clear_collection_versions(
    state: State<'_, AppState>,
    version_ids: Vec<String>,
) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    clear(&state, version_ids).map_err(Into::into)
}

fn clear(state: &AppState, seen: Vec<String>) -> Result<(), CoreError> {
    let current: HashSet<_> = versions::list(&state.data_dir)?
        .into_iter()
        .map(|v| v.id.to_string())
        .collect();
    if current != seen.into_iter().collect() {
        return Err(CoreError::InvalidTarget(
            "History changed. Review the versions before clearing.".into(),
        ));
    }
    versions::clear(&state.data_dir)
}

async fn env_keys(state: &AppState) -> BTreeSet<String> {
    state
        .active_env
        .read()
        .await
        .as_deref()
        .and_then(|name| state.env_store.get(name))
        .map(|env| env.variables.into_keys().collect())
        .unwrap_or_default()
}

#[tauri::command]
#[specta::specta]
pub async fn preview_collection_restore(
    state: State<'_, AppState>,
    version_id: String,
) -> Result<RestorePreviewIpc, IpcError> {
    let env = env_keys(&state).await;
    let _guard = state.mcp_lock.lock().expect("profile lock");
    let p = history::preview(
        &state.data_dir,
        state.collection_store.as_ref(),
        id(&version_id)?,
        &env,
    )?;
    Ok(RestorePreviewIpc {
        token: p.token,
        targets: p
            .targets
            .into_iter()
            .map(|(key, name, missing)| VersionTargetIpc {
                id: key.to_string(),
                name,
                missing,
            })
            .collect(),
        counts: p.diff.counts,
        changes: p
            .diff
            .changes
            .into_iter()
            .map(|c| VersionChangeIpc {
                kind: c.kind.into(),
                name: c.name,
            })
            .collect(),
        missing_variables: p.missing_variables.into_iter().collect(),
        protected_changes: p.protected_changes,
        unchanged: p.unchanged,
        reset: p.reset,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn restore_collection_version(
    state: State<'_, AppState>,
    version_id: String,
    token: String,
) -> Result<(), IpcError> {
    let env = env_keys(&state).await;
    let _guard = state.mcp_lock.lock().expect("profile lock");
    let result = history::restore(
        &state.data_dir,
        state.collection_store.as_ref(),
        id(&version_id)?,
        &env,
        &token,
    )?;
    // A move between identical trees can still change the current history point.
    state.agent.catalog_changed(result.changed, result.removed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use handshaker_core::{
        auth::SavedAuthConfig,
        collections::{Collection, CollectionId},
    };

    #[test]
    fn catalog_history_clear_requires_the_exact_reviewed_history() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let c = Collection {
            id: CollectionId::new(),
            name: "Accounts".into(),
            items: vec![],
            variables: Default::default(),
            auth: SavedAuthConfig::None,
            default_tls: false,
            skip_tls_verify: false,
            pinned: false,
            description: None,
            created_at: 0.0,
            expanded: false,
            links: vec![],
        };
        let store = state.collection_store.as_ref();
        history::commit(dir.path(), store, vec![], vec![c.clone()], "edit").unwrap();
        let manual = versions::save(
            dir.path(),
            &store.catalog_snapshot(),
            Some("Complete catalog".into()),
        )
        .unwrap();
        let first = list(&state).unwrap();
        assert_eq!(
            first.iter().find(|row| row.current).unwrap().id,
            manual.to_string()
        );
        history::commit(dir.path(), store, vec![c], vec![], "edit").unwrap();
        assert!(clear(&state, first.into_iter().map(|v| v.id).collect()).is_err());
        let rows = list(&state).unwrap();
        assert_eq!(rows.iter().filter(|v| v.current).count(), 1);
        assert!(rows.iter().any(|v| v.current && v.targets[0].missing));
        clear(&state, rows.into_iter().map(|v| v.id).collect()).unwrap();
        assert!(list(&state).unwrap().is_empty());
    }
}
