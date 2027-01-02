use super::*;
use crate::{
    auth::SavedAuthConfig,
    catalog::storage::Receipt,
    collections::{
        Collection, CollectionId, CollectionStore, FileCollectionStore, Folder, Item, ItemId,
    },
};
use serde_json::json;
use tempfile::tempdir;

fn sample() -> Record {
    Record::legacy(Collection {
        id: CollectionId::new(),
        name: "Accounts".into(),
        items: vec![],
        variables: [("region".into(), "never-copy-to-the-index".into())].into(),
        auth: SavedAuthConfig::None,
        default_tls: false,
        skip_tls_verify: false,
        pinned: false,
        description: None,
        created_at: 0.0,
        expanded: false,
        links: vec![],
    })
}

fn folder() -> Item {
    Item::Folder(Folder {
        id: ItemId::new(),
        name: "Billing".into(),
        expanded: true,
        items: vec![],
    })
}

fn batch(before: Vec<Record>, after: Vec<Record>, reason: &str) -> Batch {
    Batch {
        environments: vec![],
        before,
        after,
        reason: reason.into(),
        operation_id: Uuid::new_v4(),
        version: Some(Uuid::new_v4()),
        config: Default::default(),
        receipt: Receipt {
            digest: String::new(),
            reply: Value::Null,
        },
    }
}

fn commit(dir: &Path, batch: Batch) -> Uuid {
    let version = batch.version.unwrap();
    let mut map = batch
        .before
        .iter()
        .cloned()
        .map(|r| (r.collection.id, r))
        .collect();
    storage::commit(&dir.join("collections"), &mut map, batch, &|| false).unwrap();
    version
}

fn file_count(dir: &Path) -> usize {
    fs::read_dir(dir.join("agent-catalog/versions"))
        .unwrap()
        .count()
}

fn assert_files_removed(dir: &Path, remaining: usize) {
    // Windows can enumerate a delete-pending file until the final reader closes it.
    #[cfg(windows)]
    for ms in [5, 10, 20, 40, 80] {
        if file_count(dir) == remaining {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let names = fs::read_dir(dir.join("agent-catalog/versions"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), remaining, "Files after cleanup: {names:?}");
}

fn change(
    dir: &Path,
    store: &FileCollectionStore,
    before: Vec<Record>,
    after: Vec<Record>,
) -> Uuid {
    let roots = |rs: Vec<Record>| rs.into_iter().map(|r| r.collection).collect();
    history::commit(dir, store, roots(before), roots(after), "edit").unwrap();
    current_id(dir).unwrap().unwrap()
}

fn switch(dir: &Path, store: &FileCollectionStore, id: Uuid) {
    let env = Default::default();
    let p = history::preview(dir, store, id, &env).unwrap();
    history::restore(dir, store, id, &env, &p.token).unwrap();
}

#[test]
fn branching_keeps_both_tips_and_working_changes_across_restart() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let store = FileCollectionStore::load(dir.join("collections")).unwrap();
    let a = sample();
    let b = sample();
    let first = change(dir, &store, vec![], vec![a.clone(), b.clone()]);
    let baseline = list(dir).unwrap()[0].parent_id.unwrap();
    assert!(load(dir, baseline).unwrap().1.is_empty());
    let saved = list(dir).unwrap().remove(0);
    assert!(!saved.has_working_changes(&store.catalog_snapshot()));
    let mut renamed = a.clone();
    renamed.collection.name = "In progress".into();
    assert_eq!(
        change(dir, &store, vec![a.clone()], vec![renamed.clone()]),
        first
    );
    assert!(saved.has_working_changes(&store.catalog_snapshot()));
    let mut organized = renamed.clone();
    organized.collection.items.push(folder());
    let tip = change(dir, &store, vec![renamed.clone()], vec![organized.clone()]);
    assert_eq!(load(dir, tip).unwrap().1.len(), 2);
    // A, B and two distinct revisions of A. B has one physical file.
    assert_eq!(file_count(dir), 4);
    assert!(load(dir, first).unwrap().0.working_changes);
    assert!(load_snapshot(dir, first).unwrap().1.contains(&a));
    assert!(load(dir, first).unwrap().1.contains(&renamed));
    switch(dir, &store, first);
    drop(store);
    let store = FileCollectionStore::load(dir.join("collections")).unwrap();
    assert_eq!(current_id(dir).unwrap(), Some(first));
    assert_eq!(list(dir).unwrap().len(), 3);
    assert_eq!(store.get(a.collection.id).unwrap().name, "In progress");
    let fork = change(dir, &store, vec![b.clone()], vec![]);
    assert_eq!(load(dir, fork).unwrap().0.parent_id, Some(first));
    assert_eq!(load(dir, tip).unwrap().0.parent_id, Some(first));
    switch(dir, &store, tip);
    assert!(store.get(b.collection.id).is_some());
    switch(dir, &store, fork);
    assert!(store.get(b.collection.id).is_none());
    switch(dir, &store, first);
    switch(dir, &store, first);
    assert_eq!(store.get(a.collection.id).unwrap().name, a.collection.name);
    let entries = list(dir).unwrap();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries.iter().filter(|v| v.current).count(), 1);
}

#[test]
fn catalog_limit_is_global_and_shared_objects_survive_pruning() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let records = [sample(), sample()];
    let oldest = save(dir, &records, None).unwrap();
    for n in 0..CATALOG_LIMIT {
        save(dir, &records, Some(format!("Version {n}"))).unwrap();
    }
    let entries = list(dir).unwrap();
    assert_eq!(entries.len(), CATALOG_LIMIT);
    assert_eq!(file_count(dir), 2);
    assert!(entries.last().unwrap().parent_id.is_none());
    assert!(load(dir, oldest).is_err());
    assert_eq!(load(dir, entries[0].id).unwrap().1.len(), 2);
    let mut index = Index::read(dir).unwrap();
    index.prune(50, 1);
    assert_eq!(index.versions.len(), 2);
    clear(dir, || {}).unwrap();
    assert_files_removed(dir, 0);
    assert!(initialized(dir).unwrap());
    assert!(list(dir).unwrap().is_empty());
    assert_eq!(current_id(dir).unwrap(), None);
}

#[test]
fn deleting_an_oversized_collection_preserves_its_recoverable_parent() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let store = FileCollectionStore::load(dir.join("collections")).unwrap();
    let root = sample();
    let parent = change(dir, &store, vec![], vec![root.clone()]);
    let head = change(dir, &store, vec![root.clone()], vec![]);
    let mut index = Index::read(dir).unwrap();
    index.prune(CATALOG_LIMIT, 1);
    assert_eq!(index.versions[0].id, head);
    assert_eq!(index.versions[0].parent_id, Some(parent));
    index.commit(dir).unwrap();
    switch(dir, &store, parent);
    assert_eq!(store.get(root.collection.id), Some(root.collection));
}

#[test]
fn changed_shared_payload_blocks_destructive_write_and_does_not_change_head() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let store = FileCollectionStore::load(dir.join("collections")).unwrap();
    let root = sample();
    let head = change(dir, &store, vec![], vec![root.clone()]);
    let id = *Index::read(dir).unwrap().files().iter().next().unwrap();
    atomic_write_json(&payload(dir, id), &Envelope::new([sample()])).unwrap();
    assert!(load(dir, head).is_err());
    assert!(history::commit(dir, &store, vec![root.collection], vec![], "edit").is_err());
    assert_eq!(current_id(dir).unwrap(), Some(head));
    assert_eq!(store.list().len(), 1);
    assert!(!storage::pending(&dir.join("collections")).exists());
}

#[test]
fn initial_agent_field_edit_preserves_baseline_and_refreshes_only_one_safety_slot() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let a = sample();
    let b = sample();
    let mut map = [(a.collection.id, a.clone()), (b.collection.id, b)].into();
    let edit = |c: &Record| {
        let mut next = c.clone();
        next.collection.name.push('x');
        batch(vec![c.clone()], vec![next], "edit_collection")
    };
    let change = edit(&a);
    let first = change.version.unwrap();
    let next = change.after[0].clone();
    storage::commit(&dir.join("collections"), &mut map, change, &|| false).unwrap();
    let baseline = current_id(dir).unwrap().unwrap();
    assert_eq!(load(dir, baseline).unwrap().1.len(), 2);
    let change = edit(&next);
    let second = change.version.unwrap();
    storage::commit(&dir.join("collections"), &mut map, change, &|| false).unwrap();
    assert!(load(dir, first).is_err());
    assert_eq!(list(dir).unwrap().len(), 2);
    assert_eq!(load(dir, second).unwrap().1, vec![next]);
    assert_eq!(current_id(dir).unwrap().unwrap(), baseline);
    assert!(!fs::read_to_string(index_path(dir))
        .unwrap()
        .contains("never-copy-to-the-index"));
}

#[test]
fn collection_only_import_rolls_back_a_blocked_second_root_and_reopens() {
    use crate::env::{file_store::FileEnvironmentStore, Environment, EnvironmentStore};

    // Fail during staging and again at the live destination after the first rename.
    for extension in ["json.tmp", "json"] {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let collections = dir.join("collections");
        let store = FileCollectionStore::load(collections.clone()).unwrap();
        let first = sample();
        let old = sample();
        let head = change(dir, &store, vec![], vec![first.clone(), old.clone()]);
        let env_path = dir.join("environments.json");
        let envs = FileEnvironmentStore::load(env_path.clone()).unwrap();
        let dev = Environment {
            name: "dev".into(),
            variables: [("host".into(), "local".into())].into(),
            color: None,
            postman_source: None,
        };
        envs.upsert(dev.clone()).unwrap();
        // A collection-only import must not even stage an environment write.
        fs::create_dir(dir.join("environments.json.tmp")).unwrap();

        let mut updated = first.collection.clone();
        updated.name = "new name".into();
        let added = sample().collection;
        let first_path = collections.join(format!("{}.json", first.collection.id.0));
        let blocker = collections.join(format!("{}.{extension}", added.id.0));
        fs::create_dir(&blocker).unwrap();
        let first_bytes = fs::read(&first_path).unwrap();
        let env_bytes = fs::read(&env_path).unwrap();
        let history_bytes = fs::read(index_path(dir)).unwrap();
        let import = |store: &FileCollectionStore| {
            history::commit_import(
                dir,
                store,
                vec![first.collection.clone(), old.collection.clone()],
                vec![updated.clone(), added.clone()],
                &envs,
                vec![],
            )
        };
        assert!(import(&store).is_err());
        assert_eq!(fs::read(&first_path).unwrap(), first_bytes);
        assert_eq!(fs::read(&env_path).unwrap(), env_bytes);
        assert_eq!(fs::read(index_path(dir)).unwrap(), history_bytes);
        assert_eq!(current_id(dir).unwrap(), Some(head));
        assert!(!storage::pending(&collections).exists());
        assert!(!staged(dir).exists());
        assert_eq!(envs.list(), std::slice::from_ref(&dev));
        assert_eq!(
            store.get(first.collection.id).as_ref(),
            Some(&first.collection)
        );
        assert_eq!(store.get(old.collection.id).as_ref(), Some(&old.collection));
        assert!(store.get(added.id).is_none());
        drop(store);

        // Startup must work while the original obstruction is still in place.
        let reopened = FileCollectionStore::load(collections.clone()).unwrap();
        assert_eq!(
            reopened.get(first.collection.id).as_ref(),
            Some(&first.collection)
        );
        assert_eq!(
            reopened.get(old.collection.id).as_ref(),
            Some(&old.collection)
        );
        assert!(reopened.get(added.id).is_none());
        assert_eq!(
            FileEnvironmentStore::load(env_path.clone()).unwrap().list(),
            [dev]
        );
        if blocker.exists() {
            fs::remove_dir(blocker).unwrap();
        }
        import(&reopened).unwrap();
        assert_ne!(current_id(dir).unwrap(), Some(head));
        let saved = FileCollectionStore::load(collections).unwrap();
        assert_eq!(saved.get(first.collection.id), Some(updated));
        assert_eq!(saved.get(added.id), Some(added));
        assert!(saved.get(old.collection.id).is_none());
        assert_eq!(fs::read(env_path).unwrap(), env_bytes);
    }
}

#[test]
fn mixed_import_rolls_back_new_files_and_excludes_environments_from_history() {
    use crate::env::{file_store::FileEnvironmentStore, Environment, EnvironmentStore};

    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let collections = dir.join("collections");
    let store = FileCollectionStore::load(collections.clone()).unwrap();
    let env_path = dir.join("environments.json");
    let envs = FileEnvironmentStore::load(env_path.clone()).unwrap();
    let environment = Environment {
        name: "dev".into(),
        variables: [("value".into(), "env-only-value".into())].into(),
        color: None,
        postman_source: None,
    };
    let roots = vec![sample().collection, sample().collection];
    let import = || {
        history::commit_import(
            dir,
            &store,
            vec![],
            roots.clone(),
            &envs,
            vec![environment.clone()],
        )
    };
    // Both files stage. The last destination blocks publication of the batch.
    let file = |i: usize| collections.join(format!("{}.json", roots[i].id.0));
    fs::create_dir(file(1)).unwrap();
    assert!(import().is_err());
    assert!(envs.list().is_empty());
    assert!(store.list().is_empty());
    assert!(!env_path.exists());
    assert!(!file(0).exists());
    assert!(!storage::pending(&collections).exists());
    assert!(list(dir).unwrap().is_empty());

    fs::remove_dir(file(1)).unwrap();
    import().unwrap();
    assert_eq!(store.list().len(), 2);
    assert_eq!(envs.list(), [environment]);
    let index = Index::read(dir).unwrap();
    assert!(!fs::read_to_string(index_path(dir))
        .unwrap()
        .contains("env-only-value"));
    for id in index.files() {
        assert!(!fs::read_to_string(payload(dir, id))
            .unwrap()
            .contains("env-only-value"));
    }
}

#[test]
fn interrupted_multi_object_publish_replays_exactly_once() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let a = sample();
    let b = sample();
    let map = [(a.collection.id, a.clone()), (b.collection.id, b.clone())].into();
    let mut next = a.clone();
    next.collection.items.push(folder());
    let change = batch(vec![a], vec![next], "edit");
    let index = prepare(dir, &change, &map).unwrap().unwrap();
    assert_eq!(index.files().len(), 3);
    let collections = dir.join("collections");
    atomic_write_json(
        &collections.join(format!("{}.json", b.collection.id.0)),
        &Envelope::new(&b),
    )
    .unwrap();
    let mut journal = serde_json::to_value(&change).unwrap();
    journal["next_index"] = json!(index);
    let pending = storage::pending(&collections);
    for id in index.files() {
        storage::remove(&payload(dir, id)).unwrap();
    }
    for _ in 0..2 {
        atomic_write_json(&pending, &Envelope::new(&journal)).unwrap();
        assert!(list(dir).is_err());
        storage::recover(&collections).unwrap();
        assert_eq!(list(dir).unwrap().len(), 2);
        assert_eq!(file_count(dir), 3);
        assert_eq!(load(dir, change.version.unwrap()).unwrap().1.len(), 2);
    }
}

#[test]
fn cancelled_batch_and_interrupted_staging_only_remove_owned_files() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let change = batch(vec![], vec![sample(), sample()], "edit");
    let mut map = Default::default();
    let collections = dir.join("collections");
    let error = storage::commit(&collections, &mut map, change.clone(), &|| true).unwrap_err();
    assert_eq!(error.code, crate::catalog::Code::Cancelled);
    assert!(map.is_empty());
    assert!(staged_ids(dir).unwrap().is_empty());
    assert_files_removed(dir, 0);
    let index = prepare(dir, &change, &map).unwrap().unwrap();
    let other = payload(dir, Uuid::new_v4());
    fs::write(&other, "unrelated").unwrap();
    storage::recover(&collections).unwrap();
    assert!(other.exists());
    assert_files_removed(dir, 1);
    assert!(list(dir).unwrap().is_empty());
    assert_eq!(index.files().len(), 2);
    let saved = sample();
    let id = save(dir, std::slice::from_ref(&saved), None).unwrap();
    let index = Index::read(dir).unwrap();
    atomic_write_json(&staged(dir), &Envelope::new(index.files())).unwrap();
    storage::recover(&collections).unwrap();
    assert_eq!(load(dir, id).unwrap().1, vec![saved]);
}
#[test]
fn legacy_snapshot_requires_its_exact_committed_receipt_and_is_exempt_from_pruning() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let record = sample();
    let roots = vec![record.clone()];
    let backup = |committed: bool| {
        let operation = Uuid::new_v4();
        let id = Uuid::new_v4();
        let reply = json!({"status":"committed","previous_version_id":id,"operation_id":operation,"collection_id":record.collection.id.0,"revision":"next"});
        let old = json!({"version_id":id,"created_at_ms":1,"reason":"delete_collection",
                "revisions":[record.revision()],"checksum":digest(&roots),"roots":roots,"targets":reply});
        atomic_write_json(&payload(dir, id), &Envelope::new(old)).unwrap();
        if committed {
            atomic_write_json(
                &dir.join(format!("agent-catalog/receipts/{operation}.json")),
                &Envelope::new(Receipt {
                    digest: "old".into(),
                    reply,
                }),
            )
            .unwrap();
        }
        id
    };
    let cancelled = backup(false);
    let committed = backup(true);
    assert_eq!(list(dir).unwrap().len(), 1);
    assert!(load(dir, cancelled).is_err());
    assert!(tombstones(dir).unwrap().is_empty());
    assert_eq!(load(dir, committed).unwrap().1, roots);
    save(dir, &[record], None).unwrap();
    let mut index = Index::read(dir).unwrap();
    index.prune(1, 1);
    assert_eq!(index.versions[1].kind, "legacy");
    clear(dir, || {}).unwrap();
    assert!(!payload(dir, committed).exists());
    storage::remove(&index_path(dir)).unwrap();
    assert!(list(dir).unwrap().is_empty());
}

#[test]
fn desktop_writes_leave_unchanged_permissions_alone() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let mut next = sample();
    let before = next.clone();
    next.collection.items.push(folder());
    // Block just the permission writer, leaving collection publication available.
    fs::create_dir(dir.join("mcp_config.json.tmp")).unwrap();
    let mut change = batch(vec![before], vec![next], "edit");
    change.config.approvals = Some(BTreeMap::new());
    let id = commit(dir, change);
    assert!(!crate::mcp::mcp_config_path(dir).exists());
    assert_eq!(list(dir).unwrap()[0].id, id);
}
