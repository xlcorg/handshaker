//! Desktop collection history. Only metadata and summaries leave the profile.
use crate::{ipc::error::IpcError, state::AppState};
use handshaker_core::{
    catalog::{
        history::{self, Selection},
        storage, versions,
    },
    CoreError,
};
use serde::{Deserialize, Serialize};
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
pub struct DeletedItemIpc {
    collection_id: String,
    id: String,
    name: String,
    folder: bool,
    parent_id: Option<String>,
    position: usize,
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
    deleted: Vec<DeletedItemIpc>,
}

#[derive(Type, Deserialize)]
pub struct RestoreSelectionIpc {
    version_id: String,
    item_id: Option<String>,
    parent_id: Option<String>,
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
}

fn id(value: &str) -> Result<Uuid, CoreError> {
    Uuid::parse_str(value)
        .map_err(|_| CoreError::InvalidTarget("Invalid history selection.".into()))
}

impl RestoreSelectionIpc {
    fn into_core(self) -> Result<Selection, CoreError> {
        Ok(Selection {
            version_id: id(&self.version_id)?,
            item_id: self.item_id.as_deref().map(id).transpose()?,
            parent_id: self.parent_id.as_deref().map(id).transpose()?,
        })
    }
}

fn list(state: &AppState, scope: Option<Uuid>) -> Result<Vec<CollectionVersionIpc>, CoreError> {
    storage::require_ready(&state.data_dir.join("collections"))?;
    let live: HashSet<_> = state
        .collection_store
        .list()
        .into_iter()
        .map(|c| c.id.0)
        .collect();
    let mut entries = Vec::new();
    for version in versions::list(&state.data_dir)? {
        let targets: Vec<_> = version
            .targets
            .into_iter()
            .map(|t| VersionTargetIpc {
                id: t.id.to_string(),
                name: t.name,
                missing: !live.contains(&t.id) && (scope.is_some() || t.before.is_some()),
            })
            .collect();
        if !targets
            .iter()
            .any(|t| scope.map_or(t.missing, |key| t.id == key.to_string()))
        {
            continue;
        }
        let deleted = version
            .deleted
            .into_iter()
            .map(|d| DeletedItemIpc {
                collection_id: d.collection_id.to_string(),
                id: d.id.to_string(),
                name: d.name,
                folder: d.folder,
                parent_id: d.parent_id.map(|k| k.to_string()),
                position: d.position,
            })
            .collect();
        entries.push(CollectionVersionIpc {
            id: version.id.to_string(),
            created_at_ms: version.created_at_ms,
            actor: version.actor,
            reason: version.reason,
            label: version.label,
            kind: version.kind,
            bytes: version.bytes,
            targets,
            counts: version.counts,
            deleted,
        });
    }
    Ok(entries)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_versions(
    state: State<'_, AppState>,
    collection_id: Option<String>,
) -> Result<Vec<CollectionVersionIpc>, IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    list(&state, collection_id.as_deref().map(id).transpose()?).map_err(Into::into)
}

#[tauri::command]
#[specta::specta]
pub async fn save_collection_version(
    state: State<'_, AppState>,
    collection_id: String,
    label: Option<String>,
) -> Result<String, IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    storage::require_ready(&state.data_dir.join("collections"))?;
    let target = id(&collection_id)?;
    if label
        .as_ref()
        .is_some_and(|s| s.chars().count() > 100 || s.chars().any(char::is_control))
    {
        return Err(
            CoreError::InvalidTarget("Use a single line of up to 100 characters.".into()).into(),
        );
    }
    let record = state
        .collection_store
        .catalog_snapshot()
        .into_iter()
        .find(|r| r.collection.id.0 == target)
        .ok_or_else(|| CoreError::InvalidTarget("The collection no longer exists.".into()))?;
    Ok(versions::save(&state.data_dir, &record, label)?.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn clear_collection_versions(
    state: State<'_, AppState>,
    collection_id: String,
    version_ids: Vec<String>,
) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    clear(&state, id(&collection_id)?, version_ids).map_err(Into::into)
}

fn clear(state: &AppState, target: Uuid, seen: Vec<String>) -> Result<(), CoreError> {
    let current: HashSet<_> = versions::list(&state.data_dir)?
        .into_iter()
        .filter(|v| v.targets.iter().any(|t| t.id == target))
        .map(|v| v.id.to_string())
        .collect();
    if current != seen.into_iter().collect() {
        return Err(CoreError::InvalidTarget(
            "History changed. Review the versions before clearing.".into(),
        ));
    }
    versions::clear(&state.data_dir, Some(target))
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
    selection: RestoreSelectionIpc,
) -> Result<RestorePreviewIpc, IpcError> {
    let env = env_keys(&state).await;
    let _guard = state.mcp_lock.lock().expect("profile lock");
    let p = history::preview(
        &state.data_dir,
        state.collection_store.as_ref(),
        selection.into_core()?,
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
    })
}

#[tauri::command]
#[specta::specta]
pub async fn restore_collection_version(
    state: State<'_, AppState>,
    selection: RestoreSelectionIpc,
    token: String,
) -> Result<(), IpcError> {
    let env = env_keys(&state).await;
    let _guard = state.mcp_lock.lock().expect("profile lock");
    let result = history::restore(
        &state.data_dir,
        state.collection_store.as_ref(),
        selection.into_core()?,
        &env,
        &token,
    )?;
    if !result.changed.is_empty() || !result.removed.is_empty() {
        state.agent.catalog_changed(result.changed, result.removed);
    }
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
    fn deleted_view_and_clear_require_the_exact_reviewed_history() {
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
        let key = c.id.0;
        let store = state.collection_store.as_ref();
        history::commit(dir.path(), store, vec![], vec![c.clone()], "edit").unwrap();
        let manual = versions::save(dir.path(), &store.catalog_snapshot()[0], None).unwrap();
        assert!(list(&state, None).unwrap().is_empty());
        history::commit(dir.path(), store, vec![c], vec![], "edit").unwrap();
        assert!(clear(&state, key, vec![manual.to_string()]).is_err());
        let rows = list(&state, None).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|v| v.targets[0].missing));
        clear(&state, key, rows.into_iter().map(|v| v.id).collect()).unwrap();
        assert!(list(&state, None).unwrap().is_empty());
    }
}
