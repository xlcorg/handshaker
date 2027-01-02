//! Collection IPC commands (master spec §6.2). Each `#[tauri::command]` is a thin
//! wrapper over an `impl AppState` method (Plan #4b convention) so the logic is
//! unit-testable without Tauri's `State<'_, T>` plumbing — see the `#[cfg(test)]`
//! block at the bottom.

use handshaker_core::catalog::versions;
use handshaker_core::collections::ids::{CollectionId, ItemId};
use handshaker_core::collections::{tree, Collection, Item};
use handshaker_core::error::CoreError;
use tauri::State;

use crate::ipc::collection::{
    parse_collection_id, parse_item_id, CollectionEditIpc, CollectionIpc, CollectionLinkIpc,
    CollectionMetaIpc, ItemIpc, ItemSnapshotIpc, SavedAuthConfigIpc, TlsDefaultsIpc, VariablesIpc,
};
use crate::ipc::error::IpcError;
use crate::state::AppState;

fn parse_opt_item_id(s: Option<String>) -> Result<Option<ItemId>, CoreError> {
    s.map(|v| parse_item_id(&v)).transpose()
}

/// Apply one edit only while its target still holds the value the user edited.
fn replace<T: PartialEq>(live: &mut T, base: T, next: T) -> Result<(), CoreError> {
    if *live != base {
        return Err(CoreError::CatalogConflict);
    }
    *live = next;
    Ok(())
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
        let profile = self.catalog.lock();
        let mut live = self.collection_store.list();
        if live.is_empty() && !versions::initialized(&self.data_dir)? {
            profile.commit(vec![], vec![initial.into_core()?], "edit")?;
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

    fn edit_collection<T>(
        &self,
        id: CollectionId,
        reason: &str,
        edit: impl FnOnce(&mut Collection) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let profile = self.catalog.begin()?;
        let before = self.require_collection(id)?;
        let mut after = before.clone();
        let result = edit(&mut after)?;
        profile.commit(vec![before], vec![after], reason)?;
        Ok(result)
    }

    #[cfg(test)]
    pub fn collection_upsert_impl(&self, collection: CollectionIpc) -> Result<(), CoreError> {
        let next = collection.into_core()?;
        let profile = self.catalog.begin()?;
        let previous = self.collection_store.get(next.id);
        profile.commit(previous.into_iter().collect(), vec![next], "edit")
    }

    /// Publish a new root. An existing one is only changed through its own edits.
    fn collection_create_impl(&self, collection: CollectionIpc) -> Result<(), CoreError> {
        let profile = self.catalog.begin()?;
        profile.commit(vec![], vec![collection.into_core()?], "edit")
    }

    /// `explicit_delete` marks a removed Variables or Links row. Clearing a name while
    /// renaming can also shorten the list, and that must not create a version.
    pub fn collection_edit_impl(
        &self,
        id: &str,
        edit: CollectionEditIpc,
        explicit_delete: bool,
    ) -> Result<(), CoreError> {
        use CollectionEditIpc as Edit;
        let profile = self.catalog.begin()?;
        let before = self
            .collection_store
            .get(parse_collection_id(id)?)
            .ok_or(CoreError::CatalogConflict)?;
        let mut c = before.clone();
        match edit {
            Edit::Name { base, next } => replace(&mut c.name, base, next)?,
            Edit::Pinned { base, next } => replace(&mut c.pinned, base, next)?,
            Edit::Description { base, next } => replace(&mut c.description, base, next)?,
            Edit::Tls { base, next } => {
                let mut live = TlsDefaultsIpc {
                    default_tls: c.default_tls,
                    skip_tls_verify: c.skip_tls_verify,
                };
                replace(&mut live, base, next)?;
                c.default_tls = live.default_tls;
                c.skip_tls_verify = live.skip_tls_verify;
            }
            Edit::Auth { base, next } => replace(&mut c.auth, base.into_core(), next.into_core())?,
            Edit::Variables { base, next } => {
                let mut live: VariablesIpc = c.variables.into_iter().collect();
                replace(&mut live, base, next)?;
                let count = live.len();
                c.variables = live.into_iter().collect();
                // The map keeps one entry per name, so a repeated name would drop a variable.
                if c.variables.len() != count {
                    return Err(CoreError::InvalidTarget("repeated variable name".into()));
                }
            }
            Edit::Links { base, next } => replace(
                &mut c.links,
                base.into_iter().map(CollectionLinkIpc::into_core).collect(),
                next.into_iter().map(CollectionLinkIpc::into_core).collect(),
            )?,
            Edit::Request {
                item_id,
                base,
                next,
            } => match tree::find_item_mut(&mut c.items, parse_item_id(&item_id)?) {
                Some(Item::Request(r)) => {
                    replace(&mut r.template, base.into_core(), next.into_core())?
                }
                _ => return Err(CoreError::CatalogConflict),
            },
        }
        let removed = explicit_delete
            && (before.variables.len() > c.variables.len() || before.links.len() > c.links.len());
        let reason = if removed { "delete_entries" } else { "edit" };
        profile.commit(vec![before], vec![c], reason)
    }

    pub fn collection_delete_impl(&self, id: &str) -> Result<(), CoreError> {
        let profile = self.catalog.begin()?;
        let cid = parse_collection_id(id)?;
        if let Some(before) = self.collection_store.get(cid) {
            profile.commit(vec![before], vec![], "edit")?;
        }
        Ok(())
    }

    pub fn collection_set_variables_impl(
        &self,
        id: &str,
        vars: VariablesIpc,
    ) -> Result<(), CoreError> {
        let cid = parse_collection_id(id)?;
        self.edit_collection(cid, "edit", |c| {
            c.variables = vars.into_iter().collect();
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

    /// `base` is the name the user edited and must still equal the live one.
    pub fn collection_rename_item_impl(&self, collection_id: &str, item_id: &str, name: String, base: &str) -> Result<(), CoreError> {
        let cid = parse_collection_id(collection_id)?;
        let iid = parse_item_id(item_id)?;
        self.edit_collection(cid, "edit", |c| {
            if tree::find_item(&c.items, iid).is_some_and(|item| item.name() != base) {
                return Err(CoreError::CatalogConflict);
            }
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
        let profile = self.catalog.begin()?;
        let source = self.require_collection(scid)?;
        let target = self.require_collection(tcid)?;
        let mut src = source.clone();
        let mut tgt = target.clone();
        let snap = tree::delete_item(&mut src.items, iid)
            .ok_or_else(|| CoreError::InvalidTarget(format!("item {iid:?} not found in source")))?;
        tree::restore_item(&mut tgt.items, snap.item, new_parent, position as usize)?;
        profile.commit(vec![source, target], vec![src, tgt], "transfer")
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
        let _profile = self.catalog.begin()?;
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
        let _profile = self.catalog.begin()?;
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
    let _profile = state.catalog.lock();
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
pub async fn collection_create(
    state: State<'_, AppState>,
    collection: CollectionIpc,
) -> Result<(), IpcError> {
    state
        .collection_create_impl(collection)
        .map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_edit(
    state: State<'_, AppState>,
    id: String,
    edit: CollectionEditIpc,
    explicit_delete: bool,
) -> Result<(), IpcError> {
    state
        .collection_edit_impl(&id, edit, explicit_delete)
        .map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_delete(state: State<'_, AppState>, id: String) -> Result<(), IpcError> {
    state.collection_delete_impl(&id).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_set_variables(
    state: State<'_, AppState>,
    id: String,
    vars: VariablesIpc,
) -> Result<(), IpcError> {
    state
        .collection_set_variables_impl(&id, vars)
        .map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_add_item(state: State<'_, AppState>, collection_id: String, parent_id: Option<String>, item: ItemIpc) -> Result<(), IpcError> {
    state.collection_add_item_impl(&collection_id, parent_id, item).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_rename_item(state: State<'_, AppState>, collection_id: String, item_id: String, name: String, base: String) -> Result<(), IpcError> {
    state.collection_rename_item_impl(&collection_id, &item_id, name, &base).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_move_item(state: State<'_, AppState>, collection_id: String, item_id: String, new_parent_id: Option<String>, position: u32) -> Result<(), IpcError> {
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
    state
        .collection_move_item_across_impl(&source_collection_id, &item_id, &target_collection_id, new_parent_id, position)
        .map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_duplicate_item(state: State<'_, AppState>, collection_id: String, item_id: String) -> Result<String, IpcError> {
    state.collection_duplicate_item_impl(&collection_id, &item_id).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_delete_item(state: State<'_, AppState>, collection_id: String, item_id: String) -> Result<Option<ItemSnapshotIpc>, IpcError> {
    state.collection_delete_item_impl(&collection_id, &item_id).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_restore_item(state: State<'_, AppState>, collection_id: String, snapshot: ItemSnapshotIpc, parent_id: Option<String>, position: u32) -> Result<(), IpcError> {
    state.collection_restore_item_impl(&collection_id, snapshot, parent_id, position).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_set_node_auth(state: State<'_, AppState>, collection_id: String, config: SavedAuthConfigIpc) -> Result<(), IpcError> {
    state.collection_set_node_auth_impl(&collection_id, config).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn collection_bump_usage(state: State<'_, AppState>, collection_id: String, item_id: String, used_at: f64) -> Result<(), IpcError> {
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
    state.collection_set_expanded_impl(&collection_id, item_id, expanded).map_err(IpcError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use handshaker_core::catalog::storage;
    use handshaker_core::mcp::{store_mcp_config, McpConfig};
    use serde_json::json;
    use crate::ipc::collection::{FolderIpc, GrpcTemplateIpc, RequestTemplateIpc, SavedRequestIpc};
    use uuid::Uuid;

    fn empty_collection_ipc(id: u128, name: &str) -> CollectionIpc {
        CollectionIpc {
            id: Uuid::from_u128(id).to_string(),
            name: name.into(),
            items: vec![],
            variables: vec![],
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

    fn vars(rows: &[(&str, &str)]) -> VariablesIpc {
        rows.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn template(body: &str) -> RequestTemplateIpc {
        let ItemIpc::Request(mut r) = request_ipc(20, "r") else {
            unreachable!()
        };
        if let RequestTemplateIpc::Grpc(g) = &mut r.template {
            g.body_template = body.into();
        }
        r.template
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
                versions::clear(dir.path(), || {}).unwrap();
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
        base.variables = vars(&[("host", "localhost")]);
        state.collection_upsert_impl(base).unwrap();
        let edit = |from: &[(&str, &str)], to: &[(&str, &str)], delete: bool| {
            let edit = CollectionEditIpc::Variables {
                base: vars(from),
                next: vars(to),
            };
            state.collection_edit_impl(&cid(1), edit, delete)
        };
        let host = [("host", "localhost")];
        let server = [("server", "localhost")];
        edit(&host, &server, false).unwrap();
        let revision = state.agent.catalog_revision();

        // Removing a blank draft row sends unchanged persisted data.
        edit(&server, &server, true).unwrap();
        assert_eq!(state.agent.catalog_revision(), revision);
        assert!(matches!(
            edit(&host, &[], true),
            Err(CoreError::CatalogConflict)
        ));
        assert_eq!(versions::list(dir.path()).unwrap().len(), 2);

        edit(&server, &[], true).unwrap();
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
    fn an_edit_writes_only_its_target_to_live_data() {
        let state = AppState::default();
        let mut c = empty_collection_ipc(1, "c");
        c.items = vec![request_ipc(20, "r")];
        state.collection_upsert_impl(c).unwrap();
        // Another writer changes everything around the edited template.
        state
            .collection_rename_item_impl(&cid(1), &cid(20), "renamed".into(), "r")
            .unwrap();
        state
            .collection_bump_usage_impl(&cid(1), &cid(20), 7.0)
            .unwrap();
        state
            .collection_set_variables_impl(&cid(1), vars(&[("a", "1")]))
            .unwrap();

        let edit = CollectionEditIpc::Request {
            item_id: cid(20),
            base: template("{}"),
            next: template("xy"),
        };
        state.collection_edit_impl(&cid(1), edit, false).unwrap();
        let got = state.collection_get_impl(&cid(1)).unwrap();
        assert_eq!(got.variables, vars(&[("a", "1")]));
        let ItemIpc::Request(r) = &got.items[0] else {
            panic!()
        };
        assert_eq!((r.name.as_str(), r.use_count), ("renamed", 1));
        assert!(matches!(&r.template, RequestTemplateIpc::Grpc(g) if g.body_template == "xy"));
    }

    #[test]
    fn an_edit_rejects_a_changed_or_missing_target_without_writing() {
        use CollectionEditIpc as Edit;
        let state = AppState::default();
        let mut c = empty_collection_ipc(1, "c");
        c.items = vec![request_ipc(20, "r"), folder_ipc(30, "f")];
        c.variables = vars(&[("a", "1"), ("b", "2")]);
        c.skip_tls_verify = true;
        c.links = vec![
            CollectionLinkIpc {
                name: "one".into(),
                url: "1".into(),
            },
            CollectionLinkIpc {
                name: "two".into(),
                url: "2".into(),
            },
        ];
        state.collection_upsert_impl(c.clone()).unwrap();
        let before = state.collection_store.list();
        let request = |item: u128, base: &str| Edit::Request {
            item_id: cid(item),
            base: template(base),
            next: template("stale"),
        };
        let mut reversed = c.links.clone();
        reversed.reverse();
        let tls = |default_tls, skip_tls_verify| TlsDefaultsIpc {
            default_tls,
            skip_tls_verify,
        };
        let basic = |password: &str| SavedAuthConfigIpc::Basic {
            username: "u".into(),
            password: password.into(),
            environments: vec![],
        };
        for (id, edit) in [
            (1, request(20, "older body")),
            (1, request(21, "{}")),
            (1, request(30, "{}")),
            (2, request(20, "{}")),
            (
                2,
                Edit::Name {
                    base: "c".into(),
                    next: "x".into(),
                },
            ),
            (
                1,
                Edit::Name {
                    base: "old".into(),
                    next: "x".into(),
                },
            ),
            (
                1,
                Edit::Pinned {
                    base: true,
                    next: false,
                },
            ),
            (
                1,
                Edit::Description {
                    base: Some("old".into()),
                    next: None,
                },
            ),
            // One flag matches. The pair does not.
            (
                1,
                Edit::Tls {
                    base: tls(false, false),
                    next: tls(true, false),
                },
            ),
            (
                1,
                Edit::Auth {
                    base: basic("old"),
                    next: basic("new"),
                },
            ),
            (
                1,
                Edit::Variables {
                    base: vars(&[("b", "2"), ("a", "1")]),
                    next: vars(&[]),
                },
            ),
            (
                1,
                Edit::Links {
                    base: reversed,
                    next: vec![],
                },
            ),
        ] {
            let result = state.collection_edit_impl(&cid(id), edit.clone(), false);
            assert!(
                matches!(result, Err(CoreError::CatalogConflict)),
                "{edit:?}"
            );
        }
        assert_eq!(state.collection_store.list(), before);
    }

    #[test]
    fn variables_keep_their_order_with_integer_names() {
        let state = AppState::default();
        let mut c = empty_collection_ipc(1, "c");
        c.variables = vars(&[("z", "0"), ("10", "a"), ("2", "b"), ("02", "c")]);
        state.collection_upsert_impl(c.clone()).unwrap();
        let read = || {
            let live = state.collection_get_impl(&cid(1)).unwrap();
            serde_json::to_value(live.variables).unwrap()
        };
        assert_eq!(
            read(),
            serde_json::json!([["z", "0"], ["10", "a"], ["2", "b"], ["02", "c"]])
        );
        let edit = |base: &VariablesIpc, next: &[(&str, &str)]| {
            let edit = CollectionEditIpc::Variables {
                base: base.clone(),
                next: vars(next),
            };
            state.collection_edit_impl(&cid(1), edit, false)
        };
        let next = [("z", "0"), ("10", "a"), ("2", "new"), ("02", "c")];
        edit(&c.variables, &next).unwrap();
        assert_eq!(read(), serde_json::to_value(vars(&next)).unwrap());

        // Another writer moves an integer name. The values stay the same.
        let moved = [("2", "new"), ("z", "0"), ("10", "a"), ("02", "c")];
        let revision = state.agent.catalog_revision();
        edit(&vars(&next), &moved).unwrap();
        assert_eq!(state.agent.catalog_revision(), revision + 1);
        let stale = edit(&vars(&next), &[("z", "mine")]);
        assert!(matches!(stale, Err(CoreError::CatalogConflict)));
        assert_eq!(read(), serde_json::to_value(vars(&moved)).unwrap());
    }

    #[test]
    fn a_repeated_variable_name_never_reaches_storage() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let saved = vars(&[("host", "revised"), ("mode", "two")]);
        let mut c = empty_collection_ipc(1, "c");
        c.variables = saved.clone();
        state.collection_upsert_impl(c).unwrap();
        let revision = state.agent.catalog_revision();
        for explicit_delete in [false, true] {
            let edit = CollectionEditIpc::Variables {
                base: saved.clone(),
                next: vars(&[("mode", "revised"), ("mode", "two")]),
            };
            let result = state.collection_edit_impl(&cid(1), edit, explicit_delete);
            assert!(
                matches!(result, Err(CoreError::InvalidTarget(_))),
                "{result:?}"
            );
        }
        assert_eq!(state.agent.catalog_revision(), revision);
        let restarted = AppState::load(dir.path()).unwrap();
        let live = restarted.collection_get_impl(&cid(1)).unwrap();
        assert_eq!(live.variables, saved);
    }

    #[test]
    fn a_pending_journal_blocks_every_catalog_write_until_restart() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        for id in [1, 2] {
            let mut c = empty_collection_ipc(id, "c");
            c.items = vec![request_ipc(20 + id, "r")];
            state.collection_upsert_impl(c).unwrap();
        }
        let journal = storage::pending(&dir.path().join("collections"));
        std::fs::write(&journal, "{}").unwrap();
        let unchanged = || CollectionEditIpc::Name {
            base: "c".into(),
            next: "c".into(),
        };
        let results = [
            state.collection_edit_impl(&cid(1), unchanged(), false),
            state.collection_edit_impl(&cid(2), unchanged(), false),
            // A conflict would suggest a reload, which cannot help here.
            state.collection_edit_impl(&cid(404), unchanged(), false),
            state.collection_create_impl(empty_collection_ipc(3, "new")),
            state.collection_delete_impl(&cid(404)),
            state.collection_rename_item_impl(&cid(1), &cid(404), "x".into(), "r"),
            state.collection_rename_item_impl(&cid(1), &cid(21), "x".into(), "old"),
            state.collection_move_item_across_impl(&cid(1), &cid(404), &cid(2), None, 0),
            state.collection_bump_usage_impl(&cid(1), &cid(21), 1.0),
            state.collection_set_expanded_impl(&cid(1), None, true),
            // A missing target must not hide the restart advice either.
            state.collection_bump_usage_impl(&cid(404), &cid(404), 1.0),
            state.collection_set_expanded_impl(&cid(404), None, true),
            state.collection_set_variables_impl(&cid(404), vec![]),
            state.collection_add_item_impl(&cid(404), None, request_ipc(30, "r")),
        ];
        for (i, result) in results.into_iter().enumerate() {
            assert!(
                matches!(result, Err(CoreError::RecoveryRequired)),
                "write {i}: {result:?}"
            );
        }
        // Inspection still works, including a window reload.
        assert_eq!(state.collection_list_impl().len(), 2);
        assert_eq!(state.collection_get_impl(&cid(1)).unwrap().name, "c");
        let reloaded = state.catalog_initialize_impl(empty_collection_ipc(9, "starter"));
        assert_eq!(reloaded.unwrap().len(), 2);
        std::fs::remove_file(journal).unwrap();
        state
            .collection_edit_impl(&cid(2), unchanged(), false)
            .unwrap();
    }

    #[test]
    fn unreadable_mcp_settings_are_not_reported_as_a_stale_edit() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        state
            .collection_upsert_impl(empty_collection_ipc(1, "c"))
            .unwrap();
        let revision = state.agent.catalog_revision();
        std::fs::write(dir.path().join("mcp_config.json"), "{").unwrap();
        let edit = |base: &str| CollectionEditIpc::Name {
            base: base.into(),
            next: "new".into(),
        };
        let result = state.collection_edit_impl(&cid(1), edit("c"), false);
        assert!(
            matches!(result, Err(CoreError::ConfigCorrupt(_))),
            "{result:?}"
        );
        let result = state.mcp_config_get_impl().map(|_| ());
        assert!(
            matches!(result, Err(CoreError::ConfigCorrupt(_))),
            "{result:?}"
        );
        // A pending commit comes first, then the stale value is named as such.
        let journal = storage::pending(&dir.path().join("collections"));
        std::fs::write(&journal, "{}").unwrap();
        for result in [
            state.collection_edit_impl(&cid(1), edit("old"), false),
            state.mcp_config_get_impl().map(|_| ()),
        ] {
            assert!(
                matches!(result, Err(CoreError::RecoveryRequired)),
                "{result:?}"
            );
        }
        std::fs::remove_file(journal).unwrap();
        let result = state.collection_edit_impl(&cid(1), edit("old"), false);
        assert!(
            matches!(result, Err(CoreError::CatalogConflict)),
            "{result:?}"
        );
        assert_eq!(state.agent.catalog_revision(), revision);
    }

    #[test]
    fn a_rename_keeps_the_name_an_agent_committed_first() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        let config = McpConfig { enabled: true, ..Default::default() };
        store_mcp_config(dir.path(), &config).unwrap();
        let mut c = empty_collection_ipc(1, "c");
        c.items = vec![folder_ipc(30, "Original folder"), request_ipc(20, "Original request")];
        state.collection_upsert_impl(c).unwrap();
        // The call an MCP client makes after the desktop input opened.
        let agent = |tool: &str, args: serde_json::Value| {
            let profile = state.catalog.begin().unwrap();
            let settings = profile.settings().unwrap().normalized();
            profile.execute(settings, &[], tool, &args, &|| false).unwrap()
        };
        let get = || agent("get_collection", json!({"collection_id": cid(1), "view": "details"}));
        let agent_edit = |op: serde_json::Value| {
            agent("edit_collection", json!({
                "operation_id": Uuid::new_v4(),
                "collection_id": cid(1),
                "expected_revision": get()["revision"],
                "operations": [op],
            }))
        };
        let stored = |id: u128| {
            let c = state.collection_store.get(parse_collection_id(&cid(1)).unwrap()).unwrap();
            let item = tree::find_item(&c.items, parse_item_id(&cid(id)).unwrap()).unwrap();
            item.name().to_string()
        };
        let rename = |id: u128, next: &str, base: &str| {
            state.collection_rename_item_impl(&cid(1), &cid(id), next.into(), base)
        };
        for (id, original, unrelated) in [
            (30, "Original folder", json!({"op": "move_items", "items": [cid(20)], "parent": cid(30)})),
            (20, "Original request", json!({"op": "set_properties", "patch": {"description": "new"}})),
        ] {
            let start = state.agent.catalog_revision();
            agent_edit(json!({"op": "rename_item", "item": cid(id), "name": "Agent"}));
            assert_eq!(state.agent.catalog_revision(), start + 1);
            // Typed before the agent committed, submitted after it. An equal result is stale too.
            for next in ["Desktop", "Agent", original] {
                let result = rename(id, next, original);
                assert!(matches!(result, Err(CoreError::CatalogConflict)), "{result:?}");
            }
            assert_eq!(stored(id), "Agent");
            assert_eq!(state.agent.catalog_revision(), start + 1);

            // A change next to the name does not matter, and an unchanged name publishes nothing.
            agent_edit(unrelated);
            rename(id, "Desktop", "Agent").unwrap();
            rename(id, "Desktop", "Desktop").unwrap();
            assert_eq!(stored(id), "Desktop");
            assert_eq!(state.agent.catalog_revision(), start + 3);
        }
        let live = get();
        assert_eq!(live["properties"]["description"], "new", "{live}");
        assert_eq!(live["nodes"][1]["id"], cid(20), "{live}");
        assert_eq!(live["nodes"][1]["parent_id"], cid(30), "{live}");
        let result = rename(404, "Desktop", "Agent");
        assert!(matches!(result, Err(CoreError::InvalidTarget(_))), "{result:?}");

        // Unreadable settings do not hide a stale name, and only block a valid rename.
        std::fs::write(dir.path().join("mcp_config.json"), "{").unwrap();
        let result = rename(20, "x", "Agent");
        assert!(matches!(result, Err(CoreError::CatalogConflict)), "{result:?}");
        let result = rename(20, "x", "Desktop");
        assert!(matches!(result, Err(CoreError::ConfigCorrupt(_))), "{result:?}");
        assert_eq!(stored(20), "Desktop");
    }

    #[test]
    fn a_commit_that_leaves_its_journal_reports_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        state
            .collection_upsert_impl(empty_collection_ipc(1, "c"))
            .unwrap();
        // The collection file cannot be replaced, so the commit stops after its journal.
        let file = dir
            .path()
            .join("collections")
            .join(format!("{}.json", cid(1)));
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        std::fs::write(file.join("keep"), "").unwrap();
        let edit = CollectionEditIpc::Name {
            base: "c".into(),
            next: "new".into(),
        };
        let result = state.collection_edit_impl(&cid(1), edit, false);
        assert!(
            matches!(result, Err(CoreError::RecoveryRequired)),
            "{result:?}"
        );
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
