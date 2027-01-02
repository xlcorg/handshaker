//! Desktop and agent operations against one profile, with every notification recorded.
use super::coordinator::{ChangeSink, Coordinator};
use super::*;
use crate::{
    auth::SavedAuthConfig,
    collections::{CollectionId, FileCollectionStore},
    env::{file_store::FileEnvironmentStore, Environment, EnvironmentStore},
    mcp::{mcp_config_path, store_mcp_config},
};
use std::{
    cell::Cell,
    fs,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};
use tempfile::{tempdir, TempDir};

type Event = (Vec<Uuid>, Vec<Uuid>);

struct Recorder {
    store: Arc<FileCollectionStore>,
    events: Mutex<Vec<Event>>,
}

impl ChangeSink for Recorder {
    fn catalog_changed(&self, changed: Vec<Uuid>, removed: Vec<Uuid>) {
        // A listener that reads at once must already see the committed state.
        for id in &changed {
            assert!(self.store.get(CollectionId(*id)).is_some());
        }
        for id in &removed {
            assert!(self.store.get(CollectionId(*id)).is_none());
        }
        self.events.lock().unwrap().push((changed, removed));
    }
}

struct Lab {
    dir: TempDir,
    envs: FileEnvironmentStore,
    sink: Arc<Recorder>,
    catalog: Coordinator,
}

impl Lab {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let config = McpConfig {
            enabled: true,
            ..Default::default()
        };
        store_mcp_config(dir.path(), &config).unwrap();
        Self::open(dir)
    }

    fn open(dir: TempDir) -> Self {
        let store = Arc::new(FileCollectionStore::load(dir.path().join("collections")).unwrap());
        let envs = FileEnvironmentStore::load(dir.path().join("environments.json")).unwrap();
        let sink = Arc::new(Recorder {
            store: store.clone(),
            events: Mutex::new(vec![]),
        });
        let catalog = Coordinator::new(dir.path(), store, sink.clone());
        Self {
            dir,
            envs,
            sink,
            catalog,
        }
    }

    fn take(&self) -> Vec<Event> {
        std::mem::take(&mut *self.sink.events.lock().unwrap())
    }

    fn journal(&self) -> std::path::PathBuf {
        storage::pending(&self.dir.path().join("collections"))
    }

    fn file(&self, c: &Collection, extension: &str) -> std::path::PathBuf {
        let name = format!("collections/{}.{extension}", c.id.0);
        self.dir.path().join(name)
    }

    fn commit(
        &self,
        before: Vec<Collection>,
        after: Vec<Collection>,
    ) -> std::result::Result<(), CoreError> {
        self.catalog.begin()?.commit(before, after, "edit")
    }

    fn import(
        &self,
        before: Vec<Collection>,
        after: Vec<Collection>,
        envs: Vec<Environment>,
    ) -> std::result::Result<(u32, u32), CoreError> {
        self.catalog
            .begin()?
            .import(before, after, &self.envs, envs)
    }

    fn agent(&self, tool: &str, args: &Value, cancelled: &dyn Fn() -> bool) -> Result<Value> {
        let profile = self.catalog.begin().unwrap();
        let config = profile.settings().unwrap();
        profile.execute(config, &self.envs.list(), tool, args, cancelled)
    }

    fn call(&self, tool: &str, args: &Value) -> Result<Value> {
        self.agent(tool, args, &|| false)
    }
}

fn root(name: &str) -> Collection {
    Collection {
        id: CollectionId::new(),
        name: name.into(),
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

fn renamed(c: &Collection, name: &str) -> Collection {
    Collection {
        name: name.into(),
        ..c.clone()
    }
}

fn environment(name: &str) -> Environment {
    Environment {
        name: name.into(),
        variables: Default::default(),
        color: None,
        postman_source: None,
    }
}

fn create(name: &str) -> Value {
    json!({"operation_id":Uuid::new_v4(),"collection":{"name":name,"items":[]}})
}

fn rename(c: &Collection, revision: &Value, name: &str) -> Value {
    json!({"operation_id":Uuid::new_v4(),"collection_id":c.id.0,"expected_revision":revision,
        "operations":[{"op":"set_properties","patch":{"name":name}}]})
}

fn revision(lab: &Lab, c: &Collection) -> Value {
    lab.call("get_collection", &json!({"collection_id":c.id.0}))
        .unwrap()["revision"]
        .clone()
}

#[test]
fn desktop_operations_notify_once_per_committed_change() {
    let lab = Lab::new();
    let (a, b) = (root("A"), root("B"));
    lab.commit(vec![], vec![a.clone()]).unwrap();
    assert_eq!(lab.take(), [(vec![a.id.0], vec![])]);

    // One batch over two roots is one change, including an import with environments.
    let next = renamed(&a, "A2");
    lab.import(
        vec![a.clone()],
        vec![next.clone(), b.clone()],
        vec![environment("dev")],
    )
    .unwrap();
    assert_eq!(lab.take(), [(vec![a.id.0, b.id.0], vec![])]);

    lab.commit(vec![next.clone()], vec![next.clone()]).unwrap();
    let again = lab.import(
        vec![next.clone()],
        vec![next.clone()],
        vec![environment("dev")],
    );
    assert_eq!(again.unwrap(), (0, 1));
    // Environments alone never change the catalog.
    lab.import(vec![], vec![], vec![environment("qa")]).unwrap();
    let stale = lab.commit(vec![a.clone()], vec![renamed(&a, "lost")]);
    assert!(
        matches!(stale, Err(CoreError::CatalogConflict)),
        "{stale:?}"
    );
    assert_eq!(lab.take(), []);

    lab.commit(vec![b.clone()], vec![]).unwrap();
    assert_eq!(lab.take(), [(vec![], vec![b.id.0])]);
}

#[test]
fn agent_operations_notify_only_for_a_new_committed_change() {
    let lab = Lab::new();
    let args = create("Agent");
    let reply = lab.call("create_collection", &args).unwrap();
    let id = id(&reply["collection_id"]).unwrap();
    assert_eq!(lab.take(), [(vec![id], vec![])]);

    // A retry returns the receipt. The other calls read, preview or change nothing.
    assert_eq!(lab.call("create_collection", &args).unwrap(), reply);
    let c = lab.catalog.lock().collections().list().remove(0);
    let current = revision(&lab, &c);
    let mut preview = rename(&c, &current, "Preview");
    preview["dry_run"] = json!(true);
    let result = lab.call("edit_collection", &preview).unwrap();
    assert_eq!(result["status"], "preview");
    let same = rename(&c, &current, "Agent");
    let result = lab.call("edit_collection", &same).unwrap();
    assert_eq!(result["status"], "unchanged");
    let stale = rename(&c, &json!("0".repeat(64)), "Stale");
    let error = lab.call("edit_collection", &stale).unwrap_err();
    assert_eq!(error.code, Code::Conflict, "{error:?}");
    assert!(error.next_action.unwrap().contains("get_collection again"));
    assert_eq!(lab.take(), []);

    let edit = rename(&c, &current, "Renamed");
    lab.call("edit_collection", &edit).unwrap();
    assert_eq!(lab.take(), [(vec![id], vec![])]);
}

#[test]
fn a_restore_between_identical_trees_notifies_and_a_repeated_one_does_not() {
    let lab = Lab::new();
    lab.commit(vec![], vec![root("A")]).unwrap();
    lab.take();
    let env = BTreeSet::new();
    let profile = lab.catalog.begin().unwrap();
    let head = || versions::current_id(lab.dir.path()).unwrap();
    // Each save moves the active point, even over an identical tree.
    let save = |label: &str| {
        let id = profile.save_version(Some(label.into())).unwrap();
        assert_eq!(head(), Some(id));
        assert_eq!(lab.take(), [(vec![], vec![])], "{label}");
        id
    };
    let first = save("first");
    save("second");

    let preview = profile.preview_restore(first, &env).unwrap();
    assert!(preview.unchanged && !preview.reset);
    assert!(profile.restore(first, &env, "stale").is_err());
    assert_eq!(lab.take(), []);
    profile.restore(first, &env, &preview.token).unwrap();
    assert_eq!(head(), Some(first));
    assert_eq!(lab.take(), [(vec![], vec![])]);

    let again = profile.preview_restore(first, &env).unwrap();
    assert!(again.unchanged && again.reset);
    profile.restore(first, &env, &again.token).unwrap();
    assert_eq!(head(), Some(first));
    assert_eq!(lab.take(), []);
}

#[test]
fn a_rejected_save_does_not_notify() {
    let lab = Lab::new();
    lab.commit(vec![], vec![root("A")]).unwrap();
    lab.take();
    let dir = lab.dir.path();
    let head = versions::current_id(dir).unwrap();
    // The index cannot be staged, so the new point never becomes active.
    let blocker = dir.join("agent-catalog/history.json.tmp");
    fs::create_dir(&blocker).unwrap();
    let save = || lab.catalog.begin().unwrap().save_version(None);
    assert!(save().is_err());
    assert_eq!(versions::current_id(dir).unwrap(), head);
    assert_eq!(lab.take(), []);
    fs::remove_dir(&blocker).unwrap();
    save().unwrap();
    assert_eq!(lab.take(), [(vec![], vec![])]);
}

#[test]
fn clearing_history_notifies_once_and_only_when_there_was_any() {
    let lab = Lab::new();
    let dir = lab.dir.path();
    let clear = || lab.catalog.begin().unwrap().clear_versions();
    clear().unwrap();
    assert_eq!(lab.take(), []);

    let saved = root("A");
    lab.commit(vec![], vec![saved.clone()]).unwrap();
    lab.catalog.begin().unwrap().save_version(None).unwrap();
    lab.take();
    // A clear that cannot replace the index changes nothing.
    let blocker = dir.join("agent-catalog/history.json.tmp");
    fs::create_dir(&blocker).unwrap();
    assert!(clear().is_err());
    assert!(versions::current_id(dir).unwrap().is_some());
    assert_eq!(lab.take(), []);
    fs::remove_dir(&blocker).unwrap();

    clear().unwrap();
    assert_eq!(versions::current_id(dir).unwrap(), None);
    assert_eq!(lab.take(), [(vec![], vec![])]);
    clear().unwrap();
    assert_eq!(lab.take(), []);
    assert_eq!(lab.catalog.lock().collections().list(), [saved]);
}

#[test]
fn a_clear_that_leaves_a_file_behind_still_notifies_once() {
    let lab = Lab::new();
    lab.commit(vec![], vec![root("A")]).unwrap();
    lab.take();
    let files = lab.dir.path().join("agent-catalog/versions");
    let file = fs::read_dir(files).unwrap().next().unwrap().unwrap().path();
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    let clear = || lab.catalog.begin().unwrap().clear_versions();

    // The history is already empty when the cleanup fails.
    assert!(clear().is_err());
    assert_eq!(versions::current_id(lab.dir.path()).unwrap(), None);
    assert_eq!(lab.take(), [(vec![], vec![])]);
    // The retry finishes the cleanup without changing the history again.
    fs::remove_dir(&file).unwrap();
    clear().unwrap();
    assert_eq!(lab.take(), []);
}

#[test]
fn cancellation_notifies_only_if_the_change_committed() {
    let lab = Lab::new();
    // The transaction asks twice. The last answer precedes the journal.
    for stop_at in [1, 2] {
        let asked = Cell::new(0);
        let cancelled = || {
            asked.set(asked.get() + 1);
            asked.get() >= stop_at
        };
        let error = lab
            .agent("create_collection", &create("X"), &cancelled)
            .unwrap_err();
        assert_eq!(error.code, Code::Cancelled);
        assert_eq!(asked.get(), stop_at);
    }
    assert!(lab.catalog.lock().collections().list().is_empty());
    assert!(!lab.journal().exists());
    assert_eq!(lab.take(), []);

    // The caller gives up right after the last check, so the change still lands.
    let asked = Cell::new(0);
    let cancelled = || {
        asked.set(asked.get() + 1);
        asked.get() > 2
    };
    let args = create("Y");
    lab.agent("create_collection", &args, &cancelled).unwrap();
    assert!(cancelled());
    assert_eq!(lab.take().len(), 1);
    lab.call("create_collection", &args).unwrap();
    assert_eq!(lab.take(), []);
}

#[test]
fn the_first_valid_commit_wins_and_the_waiting_writer_keeps_its_preconditions() {
    for desktop_first in [true, false] {
        let lab = Lab::new();
        let base = root("base");
        lab.commit(vec![], vec![base.clone()]).unwrap();
        let edit = rename(&base, &revision(&lab, &base), "agent");
        lab.take();

        let desktop = |profile: &coordinator::Profile| {
            profile.commit(vec![base.clone()], vec![renamed(&base, "desktop")], "edit")
        };
        let agent = |profile: &coordinator::Profile| {
            profile.execute(
                profile.settings().unwrap(),
                &[],
                "edit_collection",
                &edit,
                &|| false,
            )
        };
        std::thread::scope(|scope| {
            // Both writers hold the same original value before the first one commits.
            let first = lab.catalog.begin().unwrap();
            let (started, waiting) = mpsc::channel();
            let second = scope.spawn({
                let (lab, desktop, agent) = (&lab, &desktop, &agent);
                move || {
                    started.send(()).unwrap();
                    let profile = lab.catalog.begin().unwrap();
                    if desktop_first {
                        let error = agent(&profile).unwrap_err();
                        assert_eq!(error.reason.as_deref(), Some("stale_revision"));
                    } else {
                        let error = desktop(&profile).unwrap_err();
                        assert!(matches!(error, CoreError::CatalogConflict), "{error:?}");
                    }
                }
            });
            waiting.recv().unwrap();
            std::thread::sleep(Duration::from_millis(20));
            assert!(!second.is_finished());
            if desktop_first {
                desktop(&first).unwrap();
            } else {
                agent(&first).unwrap();
            }
            // Publication finished before the waiting writer could start.
            assert_eq!(lab.take().len(), 1);
            drop(first);
            second.join().unwrap();
        });
        let name = &lab.catalog.lock().collections().list()[0].name;
        assert_eq!(name, if desktop_first { "desktop" } else { "agent" });
        assert_eq!(lab.take(), []);
    }
}

#[test]
fn a_pending_commit_outranks_unreadable_settings_and_stale_edits() {
    let lab = Lab::new();
    let saved = root("saved");
    lab.commit(vec![], vec![saved.clone()]).unwrap();
    lab.take();
    let settings = mcp_config_path(lab.dir.path());
    let readable = fs::read(&settings).unwrap();
    fs::write(&settings, "{").unwrap();
    fs::write(lab.journal(), "{}").unwrap();
    let stale = || lab.commit(vec![renamed(&saved, "old")], vec![saved.clone()]);
    let unchanged = || lab.commit(vec![saved.clone()], vec![saved.clone()]);

    for result in [stale(), unchanged()] {
        assert!(
            matches!(result, Err(CoreError::RecoveryRequired)),
            "{result:?}"
        );
    }
    // Reading the live catalog needs no recovery.
    assert_eq!(lab.catalog.lock().collections().list().len(), 1);

    fs::remove_file(lab.journal()).unwrap();
    let result = unchanged();
    assert!(
        matches!(result, Err(CoreError::ConfigCorrupt(_))),
        "{result:?}"
    );
    fs::write(&settings, readable).unwrap();
    let result = stale();
    assert!(
        matches!(result, Err(CoreError::CatalogConflict)),
        "{result:?}"
    );
    unchanged().unwrap();
    assert_eq!(lab.take(), []);
}

#[test]
fn an_import_allows_writes_after_a_complete_rollback_and_blocks_them_after_a_partial_one() {
    for interrupted in [false, true] {
        let lab = Lab::new();
        let (old, added) = (root("old"), root("added"));
        lab.commit(vec![], vec![old.clone()]).unwrap();
        lab.take();
        // The import removes `old` first. The second write then fails.
        let blocker = lab.file(&added, "json");
        fs::create_dir(&blocker).unwrap();
        // Restoring `old` needs its temporary file, so this interrupts the rollback.
        let obstruction = lab.file(&old, "json.tmp");
        if interrupted {
            fs::create_dir(&obstruction).unwrap();
        }
        let import = || lab.import(vec![old.clone()], vec![added.clone()], vec![]);
        let result = import();
        assert_eq!(lab.journal().exists(), interrupted);
        assert_eq!(lab.take(), []);
        fs::remove_dir(&blocker).unwrap();
        if !interrupted {
            assert!(
                matches!(result, Err(CoreError::Persistence(_))),
                "{result:?}"
            );
            import().unwrap();
            assert_eq!(lab.take(), [(vec![added.id.0], vec![old.id.0])]);
            continue;
        }
        assert!(
            matches!(result, Err(CoreError::RecoveryRequired)),
            "{result:?}"
        );
        fs::remove_dir(&obstruction).unwrap();
        // Clearing the obstruction does not resume writes. Only startup does.
        let result = import();
        assert!(
            matches!(result, Err(CoreError::RecoveryRequired)),
            "{result:?}"
        );
        assert_eq!(lab.take(), []);
        let lab = Lab::open(lab.dir);
        assert_eq!(
            lab.catalog.begin().unwrap().collections().list(),
            vec![added]
        );
    }
}

#[test]
fn an_interrupted_agent_commit_advises_a_restart_and_its_receipt_survives() {
    let lab = Lab::new();
    let base = root("base");
    lab.commit(vec![], vec![base.clone()]).unwrap();
    let edit = rename(&base, &revision(&lab, &base), "agent");
    lab.take();
    let blocked = lab.file(&base, "json.tmp");
    fs::create_dir(&blocked).unwrap();
    let error = lab.call("edit_collection", &edit).unwrap_err();
    assert_eq!(error.code, Code::Storage);
    assert_eq!(error.message, recovery_required().message);
    assert!(lab.journal().exists());
    assert_eq!(lab.take(), []);
    fs::remove_dir(&blocked).unwrap();

    // The lost reply proved nothing. Startup finished the change.
    let lab = Lab::open(lab.dir);
    assert_eq!(lab.catalog.lock().collections().list()[0].name, "agent");
    let reply = lab.call("edit_collection", &edit).unwrap();
    assert_eq!(reply["status"], "committed");
    assert_eq!(lab.take(), []);
}
