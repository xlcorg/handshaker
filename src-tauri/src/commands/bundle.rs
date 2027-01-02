//! Import/export bundle commands. Thin `#[tauri::command]` wrappers over
//! `impl AppState` methods (unit-testable without Tauri's `State<'_, T>`).
//! Import is a NON-DESTRUCTIVE merge: collections keyed by id, environments by
//! name — update on match, add otherwise, never delete.

use std::path::Path;

use handshaker_core::auth::SavedAuthConfig;
use handshaker_core::bundle::{self, Bundle, ImportProblem};
use handshaker_core::collections::Collection;
use handshaker_core::env::Environment;
use handshaker_core::error::CoreError;
use tauri::State;

use crate::ipc::bundle::{ImportResultIpc, ImportSummaryIpc, PostmanImportIpc};
use crate::ipc::collection::parse_collection_id;
use crate::ipc::error::IpcError;
use crate::state::AppState;

// An external collection can introduce entirely new destinations. Do not let
// them inherit credentials or a TLS exception from a local collection.
fn check_postman_target(local: &Collection) -> Result<(), CoreError> {
    if local.auth != SavedAuthConfig::None || local.skip_tls_verify {
        return Err(ImportProblem::ProtectedCollection { name: local.name.clone() }.into());
    }
    Ok(())
}

impl AppState {
    /// Read + validate an export file and count how many of its collections /
    /// environments already exist locally. Does NOT mutate anything.
    pub fn bundle_import_inspect_impl(&self, paths: &[String]) -> Result<ImportSummaryIpc, CoreError> {
        let bundle::ImportFile { bundle, postman, fingerprint } = bundle::read_import_for_profile(paths, &self.env_store.list())?;
        let mut collections_existing = std::collections::HashSet::new();
        for collection in &bundle.collections {
            if let Some(local) = self.collection_store.get(collection.id) {
                if !postman.is_empty() {
                    check_postman_target(&local)?;
                }
                collections_existing.insert(collection.id);
            }
        }
        let environments_existing: std::collections::HashSet<_> = bundle
            .environments
            .iter()
            .filter(|e| self.env_store.get(&e.name).is_some())
            .map(|e| e.name.as_str())
            .collect();
        let postman = postman
            .into_iter()
            .map(|entry| {
                let existing = match entry.collection_id {
                    Some(id) => collections_existing.contains(&id),
                    None => !entry.skipped_everything() && environments_existing.contains(entry.name.as_str()),
                };
                PostmanImportIpc::new(entry, existing)
            })
            .collect();
        Ok(ImportSummaryIpc {
            collections_total: bundle.collections.len() as u32,
            collections_existing: collections_existing.len() as u32,
            environments_total: bundle.environments.len() as u32,
            environments_existing: environments_existing.len() as u32,
            fingerprint,
            postman,
        })
    }

    /// Apply an export file as a NON-DESTRUCTIVE merge. Collections keyed by id,
    /// environments by name. On match → update (env variables merged, imported
    /// wins on shared keys); otherwise → add. Nothing is ever deleted; the active
    /// environment is untouched. Validation happens up front, so a foreign/corrupt
    /// file changes nothing.
    pub fn bundle_import_apply_impl(&self, paths: &[String], fingerprint: &str) -> Result<ImportResultIpc, CoreError> {
        let identities = |envs: &[Environment]| -> Vec<_> {
            envs.iter().map(|e| (e.name.clone(), e.postman_source)).collect()
        };
        let (profile, input) = loop {
            drop(self.catalog.begin()?);
            // Read the files without the lock. They may be on a slow drive.
            let environments = self.env_store.list();
            let input = bundle::read_import_for_profile(paths, &environments)?;
            let profile = self.catalog.begin()?;
            // The fingerprint covers the destinations. Match them again if another
            // writer changed them first.
            if identities(&self.env_store.list()) == identities(&environments) {
                break (profile, input);
            }
        };
        if input.fingerprint != fingerprint {
            return Err(CoreError::ImportChanged);
        }
        let postman = !input.postman.is_empty();
        let bundle = input.bundle;
        if postman && bundle.collections.is_empty() && bundle.environments.is_empty() {
            return Err(ImportProblem::NoData.into());
        }

        let mut collections_added = 0u32;
        let mut collections_updated = 0u32;
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for imported in bundle.collections {
            if !seen.insert(imported.id) {
                return Err(ImportProblem::DuplicateCollection.into());
            }
            if let Some(existing) = self.collection_store.get(imported.id) {
                collections_updated += 1;
                let merged = if postman {
                    check_postman_target(&existing)?;
                    bundle::merge_postman_collection(existing.clone(), imported)
                } else {
                    bundle::merge_collection(existing.clone(), imported)
                };
                if merged != existing || merged.variables.keys().ne(existing.variables.keys()) {
                    before.push(existing);
                    after.push(merged);
                }
            } else {
                collections_added += 1;
                after.push(imported);
            }
        }
        let (environments_added, environments_updated) =
            profile.import(before, after, self.env_store.as_ref(), bundle.environments)?;

        Ok(ImportResultIpc { collections_added, collections_updated, environments_added, environments_updated })
    }

    /// Gather collections (+ environments when `collection_id` is None) and write
    /// the bundle to `path`. `Some(id)` exports just that collection, no envs.
    pub fn bundle_export_impl(&self, path: String, collection_id: Option<String>) -> Result<(), CoreError> {
        let bundle = match collection_id {
            None => Bundle::new(self.collection_store.list(), self.env_store.list()),
            Some(id) => {
                let cid = parse_collection_id(&id)?;
                let c = self
                    .collection_store
                    .get(cid)
                    .ok_or_else(|| CoreError::InvalidTarget(format!("no collection {cid:?}")))?;
                Bundle::new(vec![c], vec![])
            }
        };
        bundle::write_bundle(Path::new(&path), &bundle)
    }
}

#[tauri::command]
#[specta::specta]
pub async fn bundle_export(
    state: State<'_, AppState>,
    path: String,
    collection_id: Option<String>,
) -> Result<(), IpcError> {
    state.bundle_export_impl(path, collection_id).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn bundle_import_inspect(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<ImportSummaryIpc, IpcError> {
    state.bundle_import_inspect_impl(&paths).map_err(IpcError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn bundle_import_apply(
    state: State<'_, AppState>,
    paths: Vec<String>,
    fingerprint: String,
) -> Result<ImportResultIpc, IpcError> {
    state.bundle_import_apply_impl(&paths, &fingerprint).map_err(IpcError::from)
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use handshaker_core::bundle::read_bundle;
    use handshaker_core::catalog::versions;
    use uuid::Uuid;

    use super::*;
    use crate::ipc::collection::{
        CollectionEditIpc, CollectionIpc, FolderIpc, GrpcTemplateIpc, ItemIpc, RequestTemplateIpc,
        SavedAuthConfigIpc, SavedRequestIpc,
    };

    fn apply(state: &AppState, path: &Path) -> Result<ImportResultIpc, CoreError> {
        let paths = [path.to_string_lossy().into_owned()];
        let preview = state.bundle_import_inspect_impl(&paths)?;
        state.bundle_import_apply_impl(&paths, &preview.fingerprint)
    }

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

    #[test]
    fn inspect_counts_existing_vs_new_without_mutating() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.json");

        // Source state → export file with c1, c2 + env prod, staging.
        let source = AppState::default();
        source.collection_upsert_impl(empty_collection_ipc(1, "c1")).unwrap();
        source.collection_upsert_impl(empty_collection_ipc(2, "c2")).unwrap();
        source.env_upsert_impl(handshaker_core::env::Environment { name: "prod".into(), variables: IndexMap::new(), color: None, postman_source: None }).unwrap();
        source.env_upsert_impl(handshaker_core::env::Environment { name: "staging".into(), variables: IndexMap::new(), color: None, postman_source: None }).unwrap();
        source.bundle_export_impl(src.to_string_lossy().into_owned(), None).unwrap();

        // Target already has c1 (id collision) + env prod (name collision).
        let target = AppState::default();
        target.collection_upsert_impl(empty_collection_ipc(1, "c1-local")).unwrap();
        target.env_upsert_impl(handshaker_core::env::Environment { name: "prod".into(), variables: IndexMap::new(), color: None, postman_source: None }).unwrap();

        let summary = target.bundle_import_inspect_impl(&[src.to_string_lossy().into_owned()]).unwrap();
        assert!(summary.postman.is_empty());
        assert_eq!(summary.collections_total, 2);
        assert_eq!(summary.collections_existing, 1); // c1
        assert_eq!(summary.environments_total, 2);
        assert_eq!(summary.environments_existing, 1); // prod

        // Inspect must NOT mutate.
        assert_eq!(target.collection_list_impl().len(), 1);
    }

    #[test]
    fn a_pending_commit_blocks_an_import_before_its_preview_can_look_stale() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::load(dir.path()).unwrap();
        state.collection_upsert_impl(empty_collection_ipc(1, "c1")).unwrap();
        state.env_upsert_impl(env("dev", &[])).unwrap();
        let paths = [dir.path().join("all.json").to_string_lossy().into_owned()];
        state.bundle_export_impl(paths[0].clone(), None).unwrap();
        let preview = state.bundle_import_inspect_impl(&paths).unwrap();
        let journal = handshaker_core::catalog::storage::pending(&dir.path().join("collections"));
        std::fs::write(&journal, "{}").unwrap();
        // Inspection and export change nothing, so they stay available.
        state.bundle_import_inspect_impl(&paths).unwrap();
        state.bundle_export_impl(paths[0].clone(), None).unwrap();
        let missing = ["missing.json".to_string()];
        for (paths, fingerprint) in
            [(&paths, preview.fingerprint.as_str()), (&paths, "stale"), (&missing, "stale")]
        {
            let result = state.bundle_import_apply_impl(paths, fingerprint).map(|_| ());
            assert!(matches!(result, Err(CoreError::RecoveryRequired)), "{result:?}");
        }
        std::fs::remove_file(journal).unwrap();
        let revision = state.agent.catalog_revision();
        assert!(matches!(state.bundle_import_apply_impl(&paths, "stale"), Err(CoreError::ImportChanged)));
        // Identical collections with updated environments leave the catalog alone.
        state.bundle_import_apply_impl(&paths, &preview.fingerprint).unwrap();
        assert_eq!(state.agent.catalog_revision(), revision);
    }

    #[test]
    fn export_all_writes_collections_and_envs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("all.json");
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c1")).unwrap();
        state.collection_upsert_impl(empty_collection_ipc(2, "c2")).unwrap();
        state
            .env_upsert_impl(handshaker_core::env::Environment {
                name: "prod".into(),
                variables: IndexMap::new(),
                color: None,
                postman_source: None,
            })
            .unwrap();

        state.bundle_export_impl(path.to_string_lossy().into_owned(), None).unwrap();

        let bundle = read_bundle(&path).unwrap();
        assert_eq!(bundle.collections.len(), 2);
        assert_eq!(bundle.environments.len(), 1);
    }

    #[test]
    fn export_one_writes_single_collection_no_envs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one.json");
        let state = AppState::default();
        state.collection_upsert_impl(empty_collection_ipc(1, "c1")).unwrap();
        state.collection_upsert_impl(empty_collection_ipc(2, "c2")).unwrap();
        state
            .env_upsert_impl(handshaker_core::env::Environment {
                name: "prod".into(),
                variables: IndexMap::new(),
                color: None,
                postman_source: None,
            })
            .unwrap();

        let one = Uuid::from_u128(1).to_string();
        state.bundle_export_impl(path.to_string_lossy().into_owned(), Some(one)).unwrap();

        let bundle = read_bundle(&path).unwrap();
        assert_eq!(bundle.collections.len(), 1);
        assert_eq!(bundle.collections[0].name, "c1");
        assert!(bundle.environments.is_empty());
    }

    fn env(name: &str, kv: &[(&str, &str)]) -> handshaker_core::env::Environment {
        handshaker_core::env::Environment {
            name: name.into(),
            variables: kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            color: None,
            postman_source: None,
        }
    }

    #[tokio::test]
    async fn postman_migration_previews_and_reimports_both_protocols_and_an_environment() {
        let dir = tempfile::tempdir().unwrap();
        let collection = dir.path().join("store.json");
        let environment = dir.path().join("dev.json");
        let paths = [&collection, &environment].map(|p| p.to_string_lossy().into_owned());
        let mut doc = serde_json::json!({
            "$kind": "collection", "id": "test", "name": "Store",
            "variables": [{"key":"id","value":"1"}],
            "items": [
                {"$kind":"grpc-request","name":"Read","url":"{{server}}","methodPath":"shop.Orders/Get"},
                {"$kind":"http-request","name":"List","url":"https://example.test","method":"GET"}
            ]
        });
        std::fs::write(&collection, doc.to_string()).unwrap();
        std::fs::write(
            &environment,
            r#"{"name":"Dev","_postman_variable_scope":"environment",
            "values":[{"key":"server","value":"example.test:443"},{"key":"keep","value":"skip","enabled":false}]}"#,
        )
        .unwrap();
        let target = AppState::load(dir.path()).unwrap();
        target.env_upsert_impl(env("Dev", &[("keep", "local")])).unwrap();
        target.env_active_set_impl(Some("Dev".into())).await.unwrap();

        let preview = target.bundle_import_inspect_impl(&paths).unwrap();
        assert_eq!((preview.collections_existing, preview.environments_existing), (0, 1));
        assert_eq!((preview.postman[0].requests, preview.postman[0].grpc_requests), (2, 1));
        assert!(preview.postman[1].existing);
        assert!(!serde_json::to_string(&preview).unwrap().contains("example.test"));
        assert!(target.collection_list_impl().is_empty());
        assert_eq!(target.env_store.get("Dev").unwrap().variables.len(), 1);
        let result = target.bundle_import_apply_impl(&paths, &preview.fingerprint).unwrap();
        assert_eq!((result.collections_added, result.environments_updated), (1, 1));

        let mut local = target.collection_store.list().pop().unwrap();
        let id = local.id;
        let request_id = local.items[1].id();
        local.pinned = true;
        local.variables.insert("extra".into(), "stay".into());
        target.collection_upsert_impl(CollectionIpc::from_core(local)).unwrap();
        target.collection_bump_usage_impl(&id.0.to_string(), &request_id.0.to_string(), 123.0).unwrap();
        doc["variables"][0]["value"] = "2".into();
        doc["items"][1]["method"] = "HEAD".into();
        std::fs::write(&collection, doc.to_string()).unwrap();
        let next = target.bundle_import_inspect_impl(&paths).unwrap();
        assert!(next.postman[0].existing);
        target.bundle_import_apply_impl(&paths, &next.fingerprint).unwrap();
        let revision = target.agent.catalog_revision();
        target.bundle_import_apply_impl(&paths, &next.fingerprint).unwrap();
        assert_eq!(target.agent.catalog_revision(), revision);
        drop(target);

        let restored = AppState::load(dir.path()).unwrap();
        assert_eq!(restored.env_active_get_impl().await.as_deref(), Some("Dev"));
        let dev = restored.env_store.get("Dev").unwrap();
        assert_eq!(dev.variables["server"], "example.test:443");
        assert_eq!(dev.variables["keep"], "local");
        assert_eq!(restored.collection_store.list().len(), 1);
        let store = restored.collection_store.get(id).unwrap();
        assert!(store.pinned);
        assert_eq!(store.variables["extra"], "stay");
        assert_eq!(store.variables["id"], "2");
        assert_eq!(store.items.len(), 2);
        let handshaker_core::collections::Item::Request(req) = &store.items[1] else { panic!() };
        assert_eq!((req.id, req.use_count, req.last_used_at), (request_id, 1, Some(123.0)));
        let handshaker_core::collections::RequestTemplate::Http(http) = &req.template else { panic!() };
        assert_eq!(http.method, handshaker_core::http::HttpMethod::Head);
    }

    #[test]
    fn reimport_cannot_apply_local_auth_or_tls_exceptions_to_new_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("store.json");
        let paths = [file.to_string_lossy().into_owned()];
        let mut doc = serde_json::json!({"$kind":"collection", "name":"Test","items":[]});
        std::fs::write(&file, doc.to_string()).unwrap();
        let target = AppState::default();
        apply(&target, &file).unwrap();
        doc["items"] = serde_json::json!([
            {"$kind":"grpc-request","name":"Read","url":"example.test:443","methodPath":"Api/Get","auth":{"type":"noauth"}},
            {"$kind":"grpc-request","name":"List","url":"example.test:443","methodPath":"Api/List","auth":{"type":"bearer","credentials":{"token":"{{key}}"}}}
        ]);
        std::fs::write(&file, doc.to_string()).unwrap();
        let preview = target.bundle_import_inspect_impl(&paths).unwrap();
        assert_eq!(preview.postman[0].requests, 2);
        let mut local = CollectionIpc::from_core(target.collection_store.list().pop().unwrap());
        local.auth =
            SavedAuthConfigIpc::Basic { username: "user".into(), password: "{{key}}".into(), environments: vec![] };
        target.collection_upsert_impl(local.clone()).unwrap();
        assert!(target.bundle_import_apply_impl(&paths, &preview.fingerprint).is_err());
        assert!(matches!(
            target.bundle_import_inspect_impl(&paths),
            Err(CoreError::Import(ImportProblem::ProtectedCollection { name })) if name == "Test"
        ));
        local.auth = SavedAuthConfigIpc::None;
        local.skip_tls_verify = true;
        target.collection_upsert_impl(local).unwrap();
        assert!(target.bundle_import_apply_impl(&paths, &preview.fingerprint).is_err());
        assert!(target.collection_store.list()[0].items.is_empty());
    }

    #[test]
    fn native_backup_keeps_different_sources_separate_and_updates_legacy_rows_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup.json");
        let state = AppState::default();
        let mut local = env("Dev", &[("host", "local")]);
        local.postman_source = Some(Uuid::from_u128(1));
        state.env_upsert_impl(local.clone()).unwrap();

        let mut incoming = env("Dev", &[("host", "other")]);
        incoming.postman_source = Some(Uuid::from_u128(2));
        let bundle = Bundle::new(vec![], vec![incoming, env("Dev (2)", &[])]);
        bundle::write_bundle(&backup, &bundle).unwrap();
        assert_eq!(apply(&state, &backup).unwrap().environments_added, 2);
        assert_eq!(apply(&state, &backup).unwrap().environments_updated, 2);
        assert_eq!(state.env_store.get("Dev").unwrap(), local);
        assert_eq!(state.env_store.get("Dev (3)").unwrap().variables["host"], "other");

        let legacy = Bundle::new(vec![], vec![env("Dev", &[("host", "restored")])]);
        bundle::write_bundle(&backup, &legacy).unwrap();
        assert_eq!(apply(&state, &backup).unwrap().environments_updated, 1);
        let restored = state.env_store.get("Dev").unwrap();
        assert_eq!(restored.postman_source, local.postman_source);
        assert_eq!(restored.variables["host"], "restored");
    }

    #[tokio::test]
    async fn native_backup_tracks_renamed_postman_environments_in_preview_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let postman = dir.path().join("dev.json");
        let backup = dir.path().join("backup.json");
        let paths = [backup.to_string_lossy().into_owned()];
        std::fs::write(&postman, r#"{"name":"Dev","id":"one","_postman_variable_scope":"environment",
            "values":[{"key":"host","value":"original"}]}"#).unwrap();
        let state = AppState::load(dir.path()).unwrap();
        apply(&state, &postman).unwrap();
        let source = state.env_store.get("Dev").unwrap().postman_source.unwrap();
        state.collection_upsert_impl(empty_collection_ipc(1, "Original")).unwrap();
        state.bundle_export_impl(paths[0].clone(), None).unwrap();
        let stale = state.bundle_import_inspect_impl(&paths).unwrap();

        let local = env("Local", &[("host", "edited"), ("extra", "kept")]);
        state.env_rename_impl("Dev", local).await.unwrap();
        state.collection_upsert_impl(empty_collection_ipc(1, "Edited")).unwrap();
        assert!(matches!(state.bundle_import_apply_impl(&paths, &stale.fingerprint), Err(CoreError::ImportChanged)));
        assert_eq!(state.env_store.get("Local").unwrap().variables["host"], "edited");

        let preview = state.bundle_import_inspect_impl(&paths).unwrap();
        assert!(preview.postman.is_empty());
        assert_eq!((preview.environments_total, preview.environments_existing), (1, 1));
        let result = state.bundle_import_apply_impl(&paths, &preview.fingerprint).unwrap();
        assert_eq!((result.environments_added, result.environments_updated), (0, 1));
        assert_eq!(state.collection_list_impl()[0].name, "Original");
        assert!(state.env_store.get("Dev").is_none());
        let restored = state.env_store.get("Local").unwrap();
        assert_eq!(restored.postman_source, Some(source));
        assert_eq!(restored.variables["host"], "original");
        assert_eq!(restored.variables["extra"], "kept");

        // The source match and a second, legacy row must never overwrite one another.
        let mut ambiguous = read_bundle(&backup).unwrap();
        ambiguous.environments.push(env("Local", &[("host", "unrelated")]));
        bundle::write_bundle(&backup, &ambiguous).unwrap();
        assert!(matches!(state.bundle_import_inspect_impl(&paths), Err(CoreError::EnvironmentImportConflict)));
        assert_eq!(state.env_store.get("Local").unwrap(), restored);
    }

    #[test]
    fn another_postman_source_claiming_the_previewed_name_requires_a_new_preview() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["first", "second"].map(|id| {
            let path = dir.path().join(format!("{id}.json"));
            let env = serde_json::json!({
                "_postman_variable_scope":"environment", "name":"Dev", "id":id,
                "values":[{"key":"host","value":id}]
            });
            std::fs::write(&path, env.to_string()).unwrap();
            path.to_string_lossy().into_owned()
        });
        let state = AppState::default();
        let first = state.bundle_import_inspect_impl(&paths[..1]).unwrap();
        let second = state.bundle_import_inspect_impl(&paths[1..]).unwrap();
        state.bundle_import_apply_impl(&paths[..1], &first.fingerprint).unwrap();
        assert!(state.bundle_import_apply_impl(&paths[1..], &second.fingerprint).is_err());
        assert_eq!(state.env_store.get("Dev").unwrap().variables["host"], "first");
        let updated = state.bundle_import_inspect_impl(&paths[1..]).unwrap();
        assert_eq!(updated.postman[0].name, "Dev (2)");
        state.bundle_import_apply_impl(&paths[1..], &updated.fingerprint).unwrap();
        assert_eq!(state.env_store.get("Dev (2)").unwrap().variables["host"], "second");
    }

    #[test]
    fn a_changed_or_invalid_file_in_a_batch_leaves_the_profile_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("store.json");
        let second = dir.path().join("env.json");
        let paths = [&first, &second].map(|p| p.to_string_lossy().into_owned());
        std::fs::write(first, r#"{"$kind":"collection","name":"Store","items":[]}"#).unwrap();
        let target = AppState::default();
        std::fs::write(&second, r#"{"name":"Dev","_postman_variable_scope":"environment","values":[]}"#).unwrap();
        let preview = target.bundle_import_inspect_impl(&paths).unwrap();
        std::fs::write(&second, r#"{"name":"Prod","_postman_variable_scope":"environment","values":[]}"#).unwrap();
        assert!(target.bundle_import_apply_impl(&paths, &preview.fingerprint).is_err());
        std::fs::write(&second, b"broken").unwrap();
        assert!(target.bundle_import_inspect_impl(&paths).is_err());
        assert!(target.bundle_import_apply_impl(&paths, &preview.fingerprint).is_err());
        assert!(target.collection_store.list().is_empty());
        assert!(target.env_store.list().is_empty());
    }

    #[test]
    fn mixed_import_write_failure_keeps_both_stores_and_history_unchanged() {
        let new_id = Uuid::from_u128(2);
        for blocker in [
            "environments.json.tmp".to_owned(),
            format!("collections/{new_id}.json.tmp"),
            // Staging succeeds, then the live destination blocks replacement
            // after both the environment and the previous root have changed.
            format!("collections/{new_id}.json"),
            "collections/.catalog-commit.tmp".to_owned(),
            "agent-catalog/history.json.tmp".to_owned(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("input.json");
            let roots = [(1, "updated"), (2, "added")]
                .into_iter()
                .map(|(id, name)| empty_collection_ipc(id, name).into_core().unwrap())
                .collect();
            let envs = vec![env("dev", &[("host", "new")]), env("qa", &[])];
            bundle::write_bundle(&path, &Bundle::new(roots, envs)).unwrap();
            let target = AppState::load(dir.path()).unwrap();
            target.collection_upsert_impl(empty_collection_ipc(1, "old")).unwrap();
            target.env_upsert_impl(env("dev", &[("host", "old")])).unwrap();
            let collections = target.collection_store.list();
            let environments = target.env_store.list();
            let revision = target.agent.catalog_revision();
            let head = versions::current_id(dir.path()).unwrap();
            let env_path = dir.path().join("environments.json");
            let root_path = dir.path().join(format!("collections/{}.json", Uuid::from_u128(1)));
            let old_env = std::fs::read(&env_path).unwrap();
            let old_root = std::fs::read(&root_path).unwrap();
            let blocker = dir.path().join(blocker);
            std::fs::create_dir(&blocker).unwrap();

            assert!(apply(&target, &path).is_err(), "blocked {}", blocker.display());
            assert_eq!(target.agent.catalog_revision(), revision);
            assert_eq!(target.collection_store.list(), collections);
            assert_eq!(target.env_store.list(), environments);
            assert_eq!(std::fs::read(&env_path).unwrap(), old_env);
            assert_eq!(std::fs::read(&root_path).unwrap(), old_root);
            assert!(!dir.path().join("collections/.catalog-commit").exists());
            assert_eq!(versions::current_id(dir.path()).unwrap(), head);
            // The verified rollback leaves the other collections writable.
            if blocker.ends_with(format!("{new_id}.json")) {
                let other = empty_collection_ipc(9, "other");
                target.collection_upsert_impl(other.clone()).unwrap();
                let edit = CollectionEditIpc::Name {
                    base: "other".into(),
                    next: "saved".into(),
                };
                target.collection_edit_impl(&other.id, edit, false).unwrap();
                target.collection_delete_impl(&other.id).unwrap();
            }
            drop(target);
            std::fs::remove_dir(blocker).unwrap();

            let reopened = AppState::load(dir.path()).unwrap();
            assert_eq!(reopened.collection_store.list(), collections);
            assert_eq!(reopened.env_store.list(), environments);
            let applied = apply(&reopened, &path).unwrap();
            assert_eq!((applied.collections_added, applied.collections_updated), (1, 1));
            assert_eq!((applied.environments_added, applied.environments_updated), (1, 1));
            drop(reopened);
            let saved = AppState::load(dir.path()).unwrap();
            assert_eq!(saved.collection_store.list().len(), 2);
            assert_eq!(saved.env_store.get("dev").unwrap().variables["host"], "new");
            assert!(saved.env_store.get("qa").is_some());
        }
    }

    #[test]
    fn startup_recovers_a_committed_mixed_import_before_loading_either_store() {
        use handshaker_core::catalog::storage::{pending, Batch, Receipt, Record};
        use handshaker_core::persist::{atomic_write_json, Envelope};

        let dir = tempfile::tempdir().unwrap();
        let target = AppState::load(dir.path()).unwrap();
        target.env_upsert_impl(env("dev", &[("host", "old")])).unwrap();
        let collection = empty_collection_ipc(1, "new").into_core().unwrap();
        let environments = vec![env("dev", &[("host", "new")])];
        let batch = Batch {
            before: vec![],
            after: vec![Record::legacy(collection.clone())],
            environments: environments.clone(),
            config: Default::default(),
            operation_id: Uuid::new_v4(),
            receipt: Receipt { digest: String::new(), reply: serde_json::Value::Null },
            version: None,
            reason: "import".into(),
        };
        let journal = pending(&dir.path().join("collections"));
        atomic_write_json(&journal, &Envelope::new(batch)).unwrap();
        assert!(target.env_upsert_impl(env("qa", &[])).is_err());
        drop(target);

        let reopened = AppState::load(dir.path()).unwrap();
        assert_eq!(reopened.collection_store.list(), [collection]);
        assert_eq!(reopened.env_store.list(), environments);
        assert!(!journal.exists());
    }

    #[test]
    fn bundle_merge_publishes_all_changed_roots_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.json");
        let roots = [(1, "updated"), (2, "added"), (3, "unchanged")]
            .into_iter()
            .map(|(id, name)| empty_collection_ipc(id, name).into_core().unwrap())
            .collect();
        bundle::write_bundle(&path, &Bundle::new(roots, vec![])).unwrap();
        let target = AppState::load(dir.path()).unwrap();
        target.collection_upsert_impl(empty_collection_ipc(1, "old")).unwrap();
        target.collection_upsert_impl(empty_collection_ipc(3, "unchanged")).unwrap();
        let revision = target.agent.catalog_revision();

        apply(&target, &path).unwrap();
        apply(&target, &path).unwrap();
        assert_eq!(target.agent.catalog_revision(), revision + 1);
        let entries = versions::list(dir.path()).unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].targets.len(), 2);
        assert!(entries[0].targets.iter().all(|t| t.id != Uuid::from_u128(3)));
        // Only two roots changed, but checking out the import must recover all three.
        let (_, roots) = versions::load(dir.path(), entries[0].id).unwrap();
        let mut names = roots.iter().map(|r| r.collection.name.as_str()).collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(names, ["added", "unchanged", "updated"]);
        assert_eq!(versions::load(dir.path(), entries[1].id).unwrap().1.len(), 2);
    }

    #[test]
    fn apply_merges_updates_adds_and_never_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.json");

        // Source export: c1 (renamed), c2 (new) + env prod {b:2}, staging.
        let source = AppState::default();
        source.collection_upsert_impl(empty_collection_ipc(1, "c1-from-file")).unwrap();
        source.collection_upsert_impl(empty_collection_ipc(2, "c2")).unwrap();
        source.env_upsert_impl(env("prod", &[("b", "2")])).unwrap();
        source.env_upsert_impl(env("staging", &[])).unwrap();
        source.bundle_export_impl(src.to_string_lossy().into_owned(), None).unwrap();

        // Target: c1 (local name), c9 (NOT in file), env prod {a:1}, keep {x:1}.
        let target = AppState::default();
        target.collection_upsert_impl(empty_collection_ipc(1, "c1-local")).unwrap();
        target.collection_upsert_impl(empty_collection_ipc(9, "c9-local")).unwrap();
        target.env_upsert_impl(env("prod", &[("a", "1")])).unwrap();
        target.env_upsert_impl(env("keep", &[("x", "1")])).unwrap();

        let result = apply(&target, &src).unwrap();
        assert_eq!(result.collections_added, 1); // c2
        assert_eq!(result.collections_updated, 1); // c1
        assert_eq!(result.environments_added, 1); // staging
        assert_eq!(result.environments_updated, 1); // prod

        // c1 updated to the file's name; c9 untouched; c2 added.
        let one = Uuid::from_u128(1).to_string();
        assert_eq!(target.collection_get_impl(&one).unwrap().name, "c1-from-file");
        assert!(target.collection_get_impl(&Uuid::from_u128(9).to_string()).is_ok());
        assert_eq!(target.collection_list_impl().len(), 3);

        // prod merged: a kept, b added. keep untouched. staging added.
        let prod = target.env_store.get("prod").unwrap();
        assert_eq!(prod.variables.get("a").map(String::as_str), Some("1"));
        assert_eq!(prod.variables.get("b").map(String::as_str), Some("2"));
        assert!(target.env_store.get("keep").is_some());
        assert!(target.env_store.get("staging").is_some());
    }

    fn request_ipc(id: u128, name: &str, method: &str) -> ItemIpc {
        ItemIpc::Request(SavedRequestIpc {
            id: Uuid::from_u128(id).to_string(),
            name: name.into(),
            last_used_at: None,
            use_count: 0,
            template: RequestTemplateIpc::Grpc(GrpcTemplateIpc {
                address_template: "{{host}}".into(),
                tls_override: None,
                service: "svc".into(),
                method: method.into(),
                body_template: "{}".into(),
                metadata: vec![],
                auth: SavedAuthConfigIpc::None,
            }),
        })
    }

    fn folder_ipc(id: u128, name: &str, items: Vec<ItemIpc>) -> ItemIpc {
        ItemIpc::Folder(FolderIpc {
            id: Uuid::from_u128(id).to_string(),
            name: name.into(),
            items,
            expanded: false,
        })
    }

    fn item_id(item: &ItemIpc) -> &str {
        match item {
            ItemIpc::Folder(folder) => &folder.id,
            ItemIpc::Request(request) => &request.id,
        }
    }

    fn grpc_method(item: &ItemIpc) -> &str {
        match item {
            ItemIpc::Request(SavedRequestIpc { template: RequestTemplateIpc::Grpc(template), .. }) => &template.method,
            _ => panic!("expected a grpc request"),
        }
    }

    #[test]
    fn apply_merges_items_inside_an_existing_collection() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.json");

        let mut from_file = empty_collection_ipc(1, "from-file");
        from_file.description = Some("from-file".into());
        from_file.default_tls = true;
        from_file.variables = vec![("host".into(), "file".into())];
        from_file.auth = SavedAuthConfigIpc::EnvVar {
            env_var: "HS_BEARER".into(),
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        };
        from_file.items = vec![
            folder_ipc(20, "folder-renamed", vec![
                request_ipc(21, "nested-match", "New"),
                request_ipc(23, "nested-new", "NewChild"),
                request_ipc(50, "moved-in-file", "Moved"),
            ]),
            request_ipc(30, "root-match", "NewRoot"),
            request_ipc(40, "root-new", "Added"),
        ];
        let source = AppState::default();
        source.collection_upsert_impl(from_file).unwrap();
        source.bundle_export_impl(src.to_string_lossy().into_owned(), None).unwrap();

        let mut local = empty_collection_ipc(1, "local-name");
        local.variables = vec![("only-local".into(), "stay".into())];
        local.items = vec![
            request_ipc(10, "keep", "Keep"),
            folder_ipc(20, "folder", vec![request_ipc(21, "nested-match", "Old"), request_ipc(22, "nested-keep", "NestedKeep")]),
            request_ipc(30, "root-match", "OldRoot"),
            request_ipc(50, "moved-in-file", "OldMoved"),
        ];
        let target = AppState::default();
        target.collection_upsert_impl(local).unwrap();

        let result = apply(&target, &src).unwrap();
        assert_eq!(result.collections_added, 0);
        assert_eq!(result.collections_updated, 1);

        let got = target.collection_get_impl(&Uuid::from_u128(1).to_string()).unwrap();
        assert_eq!(got.name, "from-file");
        assert_eq!(got.description.as_deref(), Some("from-file"));
        assert!(got.default_tls);
        assert_eq!(got.variables, [("host".into(), "file".into())]);
        assert!(matches!(got.auth, SavedAuthConfigIpc::EnvVar { ref env_var, .. } if env_var == "HS_BEARER"));

        let root_ids: Vec<&str> = got.items.iter().map(item_id).collect();
        let expect_root = [
            Uuid::from_u128(10).to_string(),
            Uuid::from_u128(20).to_string(),
            Uuid::from_u128(30).to_string(),
            Uuid::from_u128(50).to_string(),
            Uuid::from_u128(40).to_string(),
        ];
        assert_eq!(root_ids, expect_root.iter().map(String::as_str).collect::<Vec<_>>());

        let ItemIpc::Folder(folder) = &got.items[1] else { panic!("expected folder") };
        assert_eq!(folder.name, "folder-renamed");
        let child_ids: Vec<&str> = folder.items.iter().map(item_id).collect();
        let expect_children = [
            Uuid::from_u128(21).to_string(),
            Uuid::from_u128(22).to_string(),
            Uuid::from_u128(23).to_string(),
        ];
        assert_eq!(child_ids, expect_children.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(grpc_method(&folder.items[0]), "New");
        assert_eq!(grpc_method(&folder.items[1]), "NestedKeep");
        assert_eq!(grpc_method(&got.items[2]), "NewRoot");
        assert_eq!(grpc_method(&got.items[3]), "Moved");
        assert_eq!(grpc_method(&got.items[4]), "Added");
    }

    #[test]
    fn apply_rejects_foreign_file_and_leaves_data_intact() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, b"{ not a bundle").unwrap();
        let target = AppState::default();
        target.collection_upsert_impl(empty_collection_ipc(1, "keep")).unwrap();

        assert!(target.bundle_import_apply_impl(&[bad.to_string_lossy().into_owned()], "").is_err());
        assert_eq!(target.collection_list_impl().len(), 1); // untouched
    }

    #[test]
    fn apply_updates_env_color_only_when_imported_sets_one() {
        use handshaker_core::env::Environment;
        let dir = tempfile::tempdir().unwrap();

        // Imported color Some(..) overwrites the existing color.
        let a = dir.path().join("a.json");
        let src_a = AppState::default();
        src_a.env_upsert_impl(Environment { name: "e".into(), variables: IndexMap::new(), color: Some("blue".into()), postman_source: None }).unwrap();
        src_a.bundle_export_impl(a.to_string_lossy().into_owned(), None).unwrap();
        let tgt_a = AppState::default();
        tgt_a.env_upsert_impl(Environment { name: "e".into(), variables: IndexMap::new(), color: Some("red".into()), postman_source: None }).unwrap();
        apply(&tgt_a, &a).unwrap();
        assert_eq!(tgt_a.env_store.get("e").unwrap().color.as_deref(), Some("blue"));

        // Imported color None preserves the existing color.
        let b = dir.path().join("b.json");
        let src_b = AppState::default();
        src_b.env_upsert_impl(Environment { name: "e".into(), variables: IndexMap::new(), color: None, postman_source: None }).unwrap();
        src_b.bundle_export_impl(b.to_string_lossy().into_owned(), None).unwrap();
        let tgt_b = AppState::default();
        tgt_b.env_upsert_impl(Environment { name: "e".into(), variables: IndexMap::new(), color: Some("red".into()), postman_source: None }).unwrap();
        apply(&tgt_b, &b).unwrap();
        assert_eq!(tgt_b.env_store.get("e").unwrap().color.as_deref(), Some("red"));
    }
}
