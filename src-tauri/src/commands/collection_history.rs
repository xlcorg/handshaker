//! Desktop collection history. Only metadata and summaries leave the profile.
use crate::{ipc::error::IpcError, state::AppState};
use handshaker_core::{
    catalog::coordinator::Profile,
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

fn list(profile: &Profile) -> Result<Vec<CollectionVersionIpc>, CoreError> {
    let live = profile.collections().catalog_snapshot();
    let mut entries = Vec::new();
    for version in profile.versions()? {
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
    list(&state.catalog.begin()?).map_err(Into::into)
}

#[tauri::command]
#[specta::specta]
pub async fn save_collection_version(
    state: State<'_, AppState>,
    label: Option<String>,
) -> Result<String, IpcError> {
    let profile = state.catalog.begin()?;
    if label
        .as_ref()
        .is_some_and(|s| s.chars().count() > 100 || s.chars().any(char::is_control))
    {
        return Err(
            CoreError::InvalidTarget("Use a single line of up to 100 characters.".into()).into(),
        );
    }
    Ok(profile.save_version(label)?.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn clear_collection_versions(
    state: State<'_, AppState>,
    version_ids: Vec<String>,
) -> Result<(), IpcError> {
    clear(&state.catalog.begin()?, version_ids).map_err(Into::into)
}

fn clear(profile: &Profile, seen: Vec<String>) -> Result<(), CoreError> {
    let current: HashSet<_> = profile.versions()?
        .into_iter()
        .map(|v| v.id.to_string())
        .collect();
    if current != seen.into_iter().collect() {
        return Err(CoreError::InvalidTarget(
            "History changed. Review the versions before clearing.".into(),
        ));
    }
    profile.clear_versions()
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
    let profile = state.catalog.begin()?;
    let p = profile.preview_restore(id(&version_id)?, &env)?;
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
    let profile = state.catalog.begin()?;
    profile
        .restore(id(&version_id)?, &env, &token)
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_ipc::{AgentSink, PresenceSnap};
    use handshaker_core::{
        auth::SavedAuthConfig,
        collections::{Collection, CollectionId},
    };
    use std::sync::{Arc, Mutex};

    type Event = (u64, Vec<Uuid>, Vec<Uuid>);

    #[derive(Default)]
    struct Window(Mutex<Vec<Event>>);

    impl AgentSink for Window {
        fn presence(&self, _: PresenceSnap) {}
        fn catalog_changed(&self, revision: u64, changed: Vec<Uuid>, removed: Vec<Uuid>) {
            self.0.lock().unwrap().push((revision, changed, removed));
        }
        fn history_changed(&self, _: u32) {}
        fn history_failed(&self, _: String) {}
    }

    fn accounts() -> Collection {
        Collection {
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
        }
    }

    #[test]
    fn saving_and_clearing_history_advance_the_revision_once_each() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let window = Arc::new(Window::default());
        state.agent.set_sink(window.clone());
        let take = || std::mem::take(&mut *window.0.lock().unwrap());
        let profile = state.catalog.begin().unwrap();
        clear(&profile, vec![]).unwrap();
        assert_eq!(take(), []);
        profile.commit(vec![], vec![accounts()], "edit").unwrap();
        take();

        let start = state.agent.catalog_revision();
        let moved = |step: u64| (start + step, vec![], vec![]);
        for (step, label) in [(1, "A"), (2, "B")] {
            let saved = profile.save_version(Some(label.into())).unwrap();
            assert_eq!(take(), [moved(step)], "{label}");
            let rows = list(&profile).unwrap();
            let current: Vec<_> = rows.iter().filter(|v| v.current).collect();
            assert_eq!(current.len(), 1);
            assert_eq!(current[0].id, saved.to_string());
        }
        let reviewed: Vec<_> = list(&profile).unwrap().into_iter().map(|v| v.id).collect();
        assert!(clear(&profile, reviewed[1..].to_vec()).is_err());
        assert_eq!(take(), []);
        clear(&profile, reviewed).unwrap();
        assert!(list(&profile).unwrap().is_empty());
        assert_eq!(take(), [moved(3)]);
        clear(&profile, vec![]).unwrap();
        assert_eq!(take(), []);
        assert_eq!(state.agent.catalog_revision(), start + 3);
    }

    #[test]
    fn catalog_history_clear_requires_the_exact_reviewed_history() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let c = accounts();
        let profile = state.catalog.begin().unwrap();
        profile.commit(vec![], vec![c.clone()], "edit").unwrap();
        let manual = profile.save_version(Some("Complete catalog".into())).unwrap();
        let first = list(&profile).unwrap();
        assert_eq!(
            first.iter().find(|row| row.current).unwrap().id,
            manual.to_string()
        );
        profile.commit(vec![c], vec![], "edit").unwrap();
        assert!(clear(&profile, first.into_iter().map(|v| v.id).collect()).is_err());
        let rows = list(&profile).unwrap();
        assert_eq!(rows.iter().filter(|v| v.current).count(), 1);
        assert!(rows.iter().any(|v| v.current && v.targets[0].missing));
        clear(&profile, rows.into_iter().map(|v| v.id).collect()).unwrap();
        assert!(list(&profile).unwrap().is_empty());
    }
}
