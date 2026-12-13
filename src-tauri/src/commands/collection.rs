//! Collection IPC commands (master spec §6.2). Each `#[tauri::command]` is a thin
//! wrapper over an `impl AppState` method (Plan #4b convention) so the logic is
//! unit-testable without Tauri's `State<'_, T>` plumbing — see the `#[cfg(test)]`
//! block at the bottom.

use indexmap::IndexMap;

use handshaker_core::catalog::{history, versions};
use handshaker_core::collections::ids::{CollectionId, ItemId};
use handshaker_core::collections::{tree, Collection, Item};
use handshaker_core::error::CoreError;
use tauri::State;

use crate::ipc::collection::{
    parse_collection_id, parse_item_id, CollectionIpc, CollectionMetaIpc, ItemIpc, ItemSnapshotIpc,
    SavedAuthConfigIpc,
};
use crate::ipc::error::IpcError;
use crate::state::AppState;

fn parse_opt_item_id(s: Option<String>) -> Result<Option<ItemId>, CoreError> {
    s.map(|v| parse_item_id(&v)).transpose()
}

impl AppState {
    fn require_collection(&self, id: CollectionId) -> Result<Collection, CoreError> {
        self.collection_store
            .get(id)
            .ok_or_else(|| CoreError::InvalidTarget(format!("no collection {id:?}")))
    }

    /// Recheck the empty state under the same lock as agent edits and checkouts.
    /// An empty catalog can be a deliberate choice, even after clearing history.
    fn catalog_initialize_impl(&self, initial: CollectionIpc) -> Result<Vec<CollectionIpc>, CoreError> {
        let _guard = self.mcp_lock.lock().expect("profile lock");
        let mut live = self.collection_store.list();
        if live.is_empty() && !versions::initialized(&self.data_dir)? {
            checked_upsert(self, initial, None, false)?;
            live = self.collection_store.list();
        }
        Ok(live.into_iter().map(CollectionIpc::from_core).collect())
    }

    pub fn collection_list_impl(&self) -> Vec<CollectionMetaIpc> {
        self.collection_store
            .list()
            .into_iter()
            .map(|c| CollectionMetaIpc { id: c.id.0.to_string(), name: c.name })
            .collect()
    }

    pub fn collection_get_impl(&self, id: &str) -> Result<CollectionIpc, CoreError> {
        let cid = parse_collection_id(id)?;
        Ok(CollectionIpc::from_core(self.require_collection(cid)?))
    }

    /// Desktop commands hold the profile lock through publication and notification.
    pub(super) fn commit_collections(
        &self,
        before: Vec<Collection>,
        after: Vec<Collection>,
        reason: &str,
    ) -> Result<(), CoreError> {
        let result = history::commit(
            &self.data_dir,
            self.collection_store.as_ref(),
            before,
            after,
            reason,
        )?;
        if !result.changed.is_empty() || !result.removed.is_empty() {
            self.agent.catalog_changed(result.changed, result.removed);
        }
        Ok(())
    }

    fn edit_collection<T>(
        &self,
        id: CollectionId,
        reason: &str,
        edit: impl FnOnce(&mut Collection) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let before = self.require_collection(id)?;
        let mut after = before.clone();
        let result = edit(&mut after)?;
        self.commit_collections(vec![before], vec![after], reason)?;
        Ok(result)
    }

    #[cfg(test)]
    pub fn collection_upsert_impl(&self, collection: CollectionIpc) -> Result<(), CoreError> {
        let previous = self.collection_store.get(parse_collection_id(&collection.id)?);
        checked_upsert(self, collection, previous.map(CollectionIpc::from_core), false)
    }

    pub fn collection_delete_impl(&self, id: &str) -> Result<(), CoreError> {
        let cid = parse_collection_id(id)?;
        if let Some(before) = self.collection_store.get(cid) {
            self.commit_collections(vec![before], vec![], "edit")?;
        }
        Ok(())
    }

    pub fn collection_set_variables_impl(&self, id: &str, vars: IndexMap<String, String>) -> Result<(), CoreError> {
        let cid = parse_collection_id(id)?;
        self.edit_collection(cid, "edit", |c| {
            c.variables = vars;
            Ok(())
        })
    }

    pub fn collection_add_item_impl(&self, collection_id: &str, parent_id: Option<String>, item: ItemIpc) -> Result<(), CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let parent = parse_opt_item_id(parent_id)?;
        let core_item = item.into_core()?;
        self.edit_collection(cid, "edit", |c| {
            tree::add_item(&mut c.items, parent, core_item)
        })
    }

    pub fn collection_rename_item_impl(&self, collection_id: &str, item_id: &str, name: String) -> Result<(), CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let iid = parse_item_id(item_id)?;
        self.edit_collection(cid, "edit", |c| {
            tree::rename_item(&mut c.items, iid, name)
        })
    }

    pub fn collection_move_item_impl(&self, collection_id: &str, item_id: &str, new_parent_id: Option<String>, position: u32) -> Result<(), CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let iid = parse_item_id(item_id)?;
        let new_parent = parse_opt_item_id(new_parent_id)?;
        self.edit_collection(cid, "edit", |c| {
            tree::move_item(&mut c.items, iid, new_parent, position as usize)
        })
    }

    /// Move an item subtree from one collection into another. When source == target this is an
    /// ordinary intra-tree move (which also rejects folder-into-own-descendant cycles).
    pub fn collection_move_item_across_impl(
        &self,
        source_collection_id: &str,
        item_id: &str,
        target_collection_id: &str,
        new_parent_id: Option<String>,
        position: u32,
    ) -> Result<(), CoreError> {
        let scid = parse_collection_id(source_collection_id)?;
        let tcid = parse_collection_id(target_collection_id)?;
        if scid == tcid {
            return self.collection_move_item_impl(source_collection_id, item_id, new_parent_id, position);
        }
        let iid = parse_item_id(item_id)?;
        let new_parent = parse_opt_item_id(new_parent_id)?;
        let source = self.require_collection(scid)?;
        let target = self.require_collection(tcid)?;
        let mut src = source.clone();
        let mut tgt = target.clone();
        let snap = tree::delete_item(&mut src.items, iid)
            .ok_or_else(|| CoreError::InvalidTarget(format!("item {iid:?} not found in source")))?;
        tree::restore_item(&mut tgt.items, snap.item, new_parent, position as usize)?;
        self.commit_collections(vec![source, target], vec![src, tgt], "transfer")
    }

    pub fn collection_duplicate_item_impl(&self, collection_id: &str, item_id: &str) -> Result<String, CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let iid = parse_item_id(item_id)?;
        self.edit_collection(cid, "edit", |c| {
            Ok(tree::duplicate_item(&mut c.items, iid)?.0.to_string())
        })
    }

    pub fn collection_delete_item_impl(&self, collection_id: &str, item_id: &str) -> Result<Option<ItemSnapshotIpc>, CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let iid = parse_item_id(item_id)?;
        self.edit_collection(cid, "edit", |c| {
            Ok(tree::delete_item(&mut c.items, iid).map(ItemSnapshotIpc::from_core))
        })
    }

    pub fn collection_restore_item_impl(&self, collection_id: &str, snapshot: ItemSnapshotIpc, parent_id: Option<String>, position: u32) -> Result<(), CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let parent = parse_opt_item_id(parent_id)?;
        let item = snapshot.item.into_core()?;
        self.edit_collection(cid, "restore", |c| {
            tree::restore_item(&mut c.items, item, parent, position as usize)
        })
    }

    pub fn collection_set_node_auth_impl(
        &self,
        collection_id: &str,
        config: SavedAuthConfigIpc,
    ) -> Result<(), CoreError> {
        let cid = parse_collection_id(collection_id)?;
        self.edit_collection(cid, "edit", |c| {
            c.auth = config.into_core();
            Ok(())
        })
    }

    pub fn collection_bump_usage_impl(
        &self,
        collection_id: &str,
        item_id: &str,
        used_at: f64,
    ) -> Result<(), CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let iid = parse_item_id(item_id)?;
        let mut c = self.require_collection(cid)?;
        match tree::find_item_mut(&mut c.items, iid) {
            Some(Item::Request(r)) => {
                r.last_used_at = Some(used_at);
                r.use_count = r.use_count.saturating_add(1);
            }
            Some(Item::Folder(_)) => {
                return Err(CoreError::InvalidTarget("usage applies to requests, not folders".into()))
            }
            None => return Err(CoreError::InvalidTarget(format!("request {iid:?} not found"))),
        }
        self.collection_store.upsert(c)
    }

    /// Persist the `expanded` flag for a tree node. `item_id == None` targets the
    /// collection root; `Some(id)` targets a folder within the tree.
    pub fn collection_set_expanded_impl(
        &self,
        collection_id: &str,
        item_id: Option<String>,
        expanded: bool,
    ) -> Result<(), CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let mut c = self.require_collection(cid)?;
        match item_id {
            None => c.expanded = expanded,
            Some(iid) => {
                let iid = parse_item_id(&iid)?;
                if !tree::set_expanded(&mut c.items, iid, expanded) {
                    return Err(CoreError::InvalidTarget(format!("folder {iid:?} not found")));
                }
            }
        }
        self.collection_store.upsert(c)
    }
}

// --- command wrappers -------------------------------------------------------

#[derive(serde::Serialize, specta::Type)]
pub struct CatalogSnapshot {
    revision: u64,
    collections: Vec<CollectionIpc>,
}

#[tauri::command]
#[specta::specta]
pub async fn catalog_snapshot(
    state: State<'_, AppState>,
    ids: Option<Vec<String>>,
) -> Result<CatalogSnapshot, IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    let collections = match ids {
        None => state.collection_store.list(),
        Some(ids) => ids
            .iter()
            .map(|s| parse_collection_id(s))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter_map(|id| state.collection_store.get(id))
            .collect(),
    };
    Ok(CatalogSnapshot {
        revision: state.agent.catalog_revision(),
        collections: collections
            .into_iter()
            .map(CollectionIpc::from_core)
            .collect(),
    })
}

// The UI sends the exact base of a full-tree replacement. An old autosave must
// never recreate a removed item or replace unrelated changes in this root.
fn checked_upsert(
    state: &AppState,
    next: CollectionIpc,
    previous: Option<CollectionIpc>,
    explicit_delete: bool,
) -> Result<(), CoreError> {
    use handshaker_core::catalog::storage::content;
    let mut next = next.into_core()?;
    let saved = state.collection_store.get(next.id);
    let base = previous.map(CollectionIpc::into_core).transpose()?;
    match (base, saved.as_ref()) {
        (None, None) => {}
        (Some(base), Some(latest)) if content(&base) == content(latest) => {
            next.expanded = latest.expanded;
            fn preserve(items: &mut [Item], old: &[Item]) {
                for item in items {
                    match item {
                        Item::Request(r) => {
                            if let Some(Item::Request(prior)) = tree::find_item(old, r.id) {
                                r.last_used_at = prior.last_used_at;
                                r.use_count = prior.use_count
                            }
                        }
                        Item::Folder(f) => {
                            if let Some(Item::Folder(prior)) = tree::find_item(old, f.id) {
                                f.expanded = prior.expanded
                            }
                            preserve(&mut f.items, old)
                        }
                    }
                }
            }
            preserve(&mut next.items, &latest.items);
        }
        _ => {
            return Err(CoreError::InvalidTarget(
                "The collection changed. Review your edits.".into(),
            ))
        }
    }
    // A row's key can change while typing. A checkpoint requires a delete
    // action and fewer persisted rows, so removing an empty draft stays free.
    let removed = explicit_delete && saved.as_ref().is_some_and(|old| {
        old.variables.len() > next.variables.len() || old.links.len() > next.links.len()
    });
    let reason = if removed { "delete_entries" } else { "edit" };
    state.commit_collections(saved.into_iter().collect(), vec![next], reason)
}

#[tauri::command]
#[specta::specta]
pub async fn catalog_initialize(
    state: State<'_, AppState>,
    initial: CollectionIpc,
) -> Result<Vec<CollectionIpc>, IpcError> {
    state.catalog_initialize_impl(initial).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_list(state: State<'_, AppState>) -> Result<Vec<CollectionMetaIpc>, IpcError> {
    Ok(state.collection_list_impl())
}

#[tauri::command]
#[specta::specta]
pub async fn collection_get(state: State<'_, AppState>, id: String) -> Result<CollectionIpc, IpcError> {
    state.collection_get_impl(&id).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_upsert(
    state: State<'_, AppState>,
    collection: CollectionIpc,
    previous: Option<CollectionIpc>,
    explicit_delete: Option<bool>,
) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    checked_upsert(&state, collection, previous, explicit_delete.unwrap_or_default()).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_delete(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_delete_impl(&id).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_set_variables(state: State<'_, AppState>, id: String, vars: IndexMap<String, String>) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_set_variables_impl(&id, vars).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_add_item(state: State<'_, AppState>, collection_id: String, parent_id: Option<String>, item: ItemIpc) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_add_item_impl(&collection_id, parent_id, item).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_rename_item(state: State<'_, AppState>, collection_id: String, item_id: String, name: String) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_rename_item_impl(&collection_id, &item_id, name).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_move_item(state: State<'_, AppState>, collection_id: String, item_id: String, new_parent_id: Option<String>, position: u32) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_move_item_impl(&collection_id, &item_id, new_parent_id, position).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_move_item_across(
    state: State<'_, AppState>,
    source_collection_id: String,
    item_id: String,
    target_collection_id: String,
    new_parent_id: Option<String>,
    position: u32,
) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state
        .collection_move_item_across_impl(&source_collection_id, &item_id, &target_collection_id, new_parent_id, position)
        .map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_duplicate_item(state: State<'_, AppState>, collection_id: String, item_id: String) -> Result<String, IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_duplicate_item_impl(&collection_id, &item_id).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_delete_item(state: State<'_, AppState>, collection_id: String, item_id: String) -> Result<Option<ItemSnapshotIpc>, IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_delete_item_impl(&collection_id, &item_id).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_restore_item(state: State<'_, AppState>, collection_id: String, snapshot: ItemSnapshotIpc, parent_id: Option<String>, position: u32) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_restore_item_impl(&collection_id, snapshot, parent_id, position).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_set_node_auth(state: State<'_, AppState>, collection_id: String, config: SavedAuthConfigIpc) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_set_node_auth_impl(&collection_id, config).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_bump_usage(state: State<'_, AppState>, collection_id: String, item_id: String, used_at: f64) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_bump_usage_impl(&collection_id, &item_id, used_at).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_set_expanded(
    state: State<'_, AppState>,
    collection_id: String,
    item_id: Option<String>,
    expanded: bool,
) -> Result<(), IpcError> {
    let _guard = state.mcp_lock.lock().expect("profile lock");
    state.collection_set_expanded_impl(&collection_id, item_id, expanded).map_err(IpcError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::collection::{FolderIpc, GrpcTemplateIpc, RequestTemplateIpc, SavedRequestIpc};
    use uuid::Uuid;

    fn empty_collection_ipc(id: u128, name: &str) -> CollectionIpc {
        CollectionIpc {
            id: Uuid::from_u128(id).to_string(),
            name: name.into(),
            items: vec![],
            variables: IndexMap::new(),
            auth: SavedAuthConfigIpc::None,
            default_tls: false,
            skip_tls_verify: false,
            pinned: false,
            description: None,
            created_at: 0.0,
            expanded: false,
            links: vec![],
        }
    }

    fn request_ipc(id: u128, name: &str) -> ItemIpc {
        ItemIpc::Request(SavedRequestIpc {
            id: Uuid::from_u128(id).to_string(),
            name: name.into(),
            last_used_at: None,
            use_count: 0,
            template: RequestTemplateIpc::Grpc(GrpcTemplateIpc {
                address_template: "{{host}}".into(),
                tls_override: None,
                service: "svc".into(),
                method: "M".into(),
                body_template: "{}".into(),
                metadata: vec![],
                auth: SavedAuthConfigIpc::None,
            }),
        })
    }

    fn folder_ipc(id: u128, name: &str) -> ItemIpc {
        ItemIpc::Folder(FolderIpc {
            id: Uuid::from_u128(id).to_string(),
            name: name.into(),
            items: vec![],
            expanded: false,
        })
    }

    fn cid(id: u128) -> String {
        Uuid::from_u128(id).to_string()
    }

    #[test]
    fn upsert_then_get_round_trips_tree() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        state.collection_add_item_impl(&cid(1), None, folder_ipc(10, "f")).unwrap();
        state.collection_add_item_impl(&cid(1), Some(cid(10)), request_ipc(20, "r")).unwrap();
        let got = state.collection_get_impl(&cid(1)).unwrap();
        assert_eq!(got.items.len(), 1); // the folder
    }

    #[test]
    fn add_item_idempotent_on_dup_id_and_bad_parent_errors() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        state.collection_add_item_impl(&cid(1), None, request_ipc(20, "r")).unwrap();
        // dup id → Ok, no growth
        state.collection_add_item_impl(&cid(1), None, request_ipc(20, "r2")).unwrap();
        assert_eq!(state.collection_get_impl(&cid(1)).unwrap().items.len(), 1);
        // bad parent → InvalidTarget
        let err = state.collection_add_item_impl(&cid(1), Some(cid(999)), request_ipc(21, "x")).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTarget(_)));
    }

    #[test]
    fn delete_collection_is_idempotent() {
        let state = AppState::default();
        state.collection_delete_impl(&cid(404)).unwrap(); // missing → Ok
    }

    #[test]
    fn move_item_rejects_cyclic_move() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        state.collection_add_item_impl(&cid(1), None, folder_ipc(10, "outer")).unwrap();
        state.collection_add_item_impl(&cid(1), Some(cid(10)), folder_ipc(11, "inner")).unwrap();
        let err = state.collection_move_item_impl(&cid(1), &cid(10), Some(cid(11)), 0).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTarget(_)));
    }

    #[test]
    fn move_across_collections_relocates_item() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "src")).unwrap();
        state.collection_upsert_impl(empty_collection_ipc(2, "dst")).unwrap();
        state.collection_add_item_impl(&cid(1), None, request_ipc(20, "r")).unwrap();
        state
            .collection_move_item_across_impl(&cid(1), &cid(20), &cid(2), None, 0)
            .unwrap();
        assert_eq!(state.collection_get_impl(&cid(1)).unwrap().items.len(), 0);
        let dst = state.collection_get_impl(&cid(2)).unwrap();
        assert_eq!(dst.items.len(), 1);
        assert!(matches!(&dst.items[0], ItemIpc::Request(r) if r.id == cid(20)));
    }

    #[test]
    fn move_across_into_target_folder() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "src")).unwrap();
        state.collection_upsert_impl(empty_collection_ipc(2, "dst")).unwrap();
        state.collection_add_item_impl(&cid(1), None, request_ipc(20, "r")).unwrap();
        state.collection_add_item_impl(&cid(2), None, folder_ipc(30, "f")).unwrap();
        state
            .collection_move_item_across_impl(&cid(1), &cid(20), &cid(2), Some(cid(30)), 0)
            .unwrap();
        let dst = state.collection_get_impl(&cid(2)).unwrap();
        let folder = match &dst.items[0] {
            ItemIpc::Folder(f) => f,
            _ => panic!("expected folder"),
        };
        assert_eq!(folder.items.len(), 1);
        assert_eq!(state.collection_get_impl(&cid(1)).unwrap().items.len(), 0); // removed from source
    }

    #[test]
    fn move_across_same_collection_delegates_to_move() {
        // source == target → behaves like an intra-tree move (and rejects cycles).
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        state.collection_add_item_impl(&cid(1), None, folder_ipc(10, "outer")).unwrap();
        state.collection_add_item_impl(&cid(1), Some(cid(10)), folder_ipc(11, "inner")).unwrap();
        let err = state
            .collection_move_item_across_impl(&cid(1), &cid(10), &cid(1), Some(cid(11)), 0)
            .unwrap_err();
        assert!(matches!(err, CoreError::InvalidTarget(_)));
    }

    #[test]
    fn move_across_missing_item_errors_and_persists_nothing() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "src")).unwrap();
        state.collection_upsert_impl(empty_collection_ipc(2, "dst")).unwrap();
        let err = state
            .collection_move_item_across_impl(&cid(1), &cid(999), &cid(2), None, 0)
            .unwrap_err();
        assert!(matches!(err, CoreError::InvalidTarget(_)));
        assert_eq!(state.collection_get_impl(&cid(2)).unwrap().items.len(), 0);
    }

    #[test]
    fn duplicate_grows_tree_and_returns_new_id() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        state.collection_add_item_impl(&cid(1), None, request_ipc(20, "r")).unwrap();
        let new_id = state.collection_duplicate_item_impl(&cid(1), &cid(20)).unwrap();
        assert_ne!(new_id, cid(20));
        assert_eq!(state.collection_get_impl(&cid(1)).unwrap().items.len(), 2);
    }

    #[test]
    fn delete_item_returns_snapshot_then_restore() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        state.collection_add_item_impl(&cid(1), None, request_ipc(20, "r")).unwrap();
        let snap = state.collection_delete_item_impl(&cid(1), &cid(20)).unwrap().unwrap();
        assert_eq!(state.collection_get_impl(&cid(1)).unwrap().items.len(), 0);
        state.collection_restore_item_impl(&cid(1), snap, None, 0).unwrap();
        assert_eq!(state.collection_get_impl(&cid(1)).unwrap().items.len(), 1);
        // deleting a missing item → Ok(None)
        assert!(state.collection_delete_item_impl(&cid(1), &cid(999)).unwrap().is_none());
    }

    #[test]
    fn set_node_auth_writes_the_collection() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        let cfg = SavedAuthConfigIpc::EnvVar {
            env_var: "TOK".into(),
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        };
        state.collection_set_node_auth_impl(&cid(1), cfg).unwrap();
        let got = state.collection_get_impl(&cid(1)).unwrap();
        assert!(matches!(got.auth, SavedAuthConfigIpc::EnvVar { .. }));
    }

    #[test]
    fn bump_usage_sets_last_used_and_increments_count() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        state.collection_add_item_impl(&cid(1), None, request_ipc(20, "r")).unwrap();
        state.collection_bump_usage_impl(&cid(1), &cid(20), 555.0).unwrap();
        state.collection_bump_usage_impl(&cid(1), &cid(20), 777.0).unwrap();
        let got = state.collection_get_impl(&cid(1)).unwrap();
        let req = match &got.items[0] {
            ItemIpc::Request(r) => r,
            _ => panic!(),
        };
        assert_eq!(req.last_used_at, Some(777.0));
        assert_eq!(req.use_count, 2);
    }

    #[test]
    fn set_expanded_persists_collection_and_folder() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        state.collection_add_item_impl(&cid(1), None, folder_ipc(10, "f")).unwrap();
        // collection-level (item_id = None)
        state.collection_set_expanded_impl(&cid(1), None, true).unwrap();
        assert!(state.collection_get_impl(&cid(1)).unwrap().expanded);
        // folder-level
        state.collection_set_expanded_impl(&cid(1), Some(cid(10)), true).unwrap();
        let c = state.collection_get_impl(&cid(1)).unwrap();
        assert!(matches!(&c.items[0], ItemIpc::Folder(f) if f.expanded));
    }

    #[test]
    fn set_expanded_missing_folder_errors() {
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c")).unwrap();
        let err = state.collection_set_expanded_impl(&cid(1), Some(cid(999)), true).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTarget(_)));
    }

    #[test]
    fn starter_collection_is_only_created_for_a_new_profile() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let first = state.catalog_initialize_impl(empty_collection_ipc(1, "starter")).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, cid(1));
        let entries = versions::list(dir.path()).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].current);
        assert_eq!(entries[0].parent_id, Some(entries[1].id));
        assert_eq!(entries[1].kind, "baseline");
        assert!(versions::load(dir.path(), entries[1].id).unwrap().1.is_empty());
        assert_eq!(versions::load(dir.path(), entries[0].id).unwrap().1.len(), 1);

        // A root created between the list and the seed command wins the race.
        let again = state.catalog_initialize_impl(empty_collection_ipc(2, "other")).unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].id, cid(1));
        assert_eq!(versions::list(dir.path()).unwrap().len(), 2);
        state.collection_delete_impl(&cid(1)).unwrap();
        let entries = versions::list(dir.path()).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(versions::load(dir.path(), entries[0].id).unwrap().1.is_empty());
        drop(state);

        for clear in [false, true] {
            if clear {
                versions::clear(dir.path()).unwrap();
            }
            let state = AppState::load(dir.path()).unwrap();
            let revision = state.agent.catalog_revision();
            let reopened = state.catalog_initialize_impl(empty_collection_ipc(3, "new")).unwrap();
            assert!(reopened.is_empty());
            assert_eq!(state.agent.catalog_revision(), revision);
            assert_eq!(versions::list(dir.path()).unwrap().len(), if clear { 0 } else { 3 });
        }
    }

    #[test]
    fn desktop_transfer_publishes_one_version_and_one_change() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let mut src = empty_collection_ipc(1, "src");
        src.items = vec![request_ipc(20, "r")];
        state.collection_upsert_impl(src).unwrap();
        state.collection_upsert_impl(empty_collection_ipc(2, "dst")).unwrap();
        let revision = state.agent.catalog_revision();

        state.collection_move_item_across_impl(&cid(1), &cid(20), &cid(2), None, 0).unwrap();
        assert_eq!(state.agent.catalog_revision(), revision + 1);
        let entries = versions::list(dir.path()).unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].targets.len(), 2);
        for (index, owner) in [(0, 2), (1, 1)] {
            let (_, roots) = versions::load(dir.path(), entries[index].id).unwrap();
            assert_eq!(roots.len(), 2);
            let owners: Vec<_> = roots.iter()
                .filter(|root| !root.collection.items.is_empty())
                .map(|root| root.collection.id.0)
                .collect();
            assert_eq!(owners, vec![Uuid::from_u128(owner)]);
        }
    }

    #[test]
    fn only_removing_a_saved_row_creates_a_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let mut base = empty_collection_ipc(1, "api");
        base.variables.insert("host".into(), "localhost".into());
        state.collection_upsert_impl(base.clone()).unwrap();
        let mut renamed = base.clone();
        renamed.variables.clear();
        renamed.variables.insert("server".into(), "localhost".into());
        checked_upsert(&state, renamed.clone(), Some(base.clone()), false).unwrap();
        let revision = state.agent.catalog_revision();

        // Removing a blank draft row sends unchanged persisted data.
        checked_upsert(&state, renamed.clone(), Some(renamed.clone()), true).unwrap();
        assert_eq!(state.agent.catalog_revision(), revision);
        let mut removed = renamed.clone();
        removed.variables.clear();
        assert!(checked_upsert(&state, removed.clone(), Some(base), true).is_err());
        assert_eq!(versions::list(dir.path()).unwrap().len(), 2);

        checked_upsert(&state, removed, Some(renamed), true).unwrap();
        let entries = versions::list(dir.path()).unwrap();
        assert_eq!(entries.len(), 3);
        let (_, roots) = versions::load(dir.path(), entries[0].id).unwrap();
        assert!(roots[0].collection.variables.is_empty());
        // The rename stays on the preceding version as a working change.
        let (_, previous) = versions::load(dir.path(), entries[1].id).unwrap();
        assert_eq!(previous[0].collection.variables["server"], "localhost");
        let (_, saved) = versions::load_snapshot(dir.path(), entries[1].id).unwrap();
        assert_eq!(saved[0].collection.variables["host"], "localhost");
        assert_eq!(state.agent.catalog_revision(), revision + 1);
    }

    #[test]
    fn failed_transfer_backup_changes_neither_root_and_publishes_no_event() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let mut src = empty_collection_ipc(1, "src");
        src.items = vec![request_ipc(20, "r")];
        state.collection_upsert_impl(src).unwrap();
        state.collection_upsert_impl(empty_collection_ipc(2, "dst")).unwrap();
        let revision = state.agent.catalog_revision();

        let marker = dir.path().join("agent-catalog/.staged-version.tmp");
        std::fs::create_dir(&marker).unwrap();
        assert!(state.collection_move_item_across_impl(&cid(1), &cid(20), &cid(2), None, 0).is_err());
        assert_eq!(state.agent.catalog_revision(), revision);
        std::fs::remove_dir(marker).unwrap();
        drop(state);
        let state = AppState::load(dir.path()).unwrap();
        assert_eq!(versions::list(dir.path()).unwrap().len(), 3);
        let src = state.collection_get_impl(&cid(1)).unwrap();
        assert!(matches!(&src.items[..], [ItemIpc::Request(r)] if r.id == cid(20)));
        assert!(state.collection_get_impl(&cid(2)).unwrap().items.is_empty());
    }
}
