//! Disk-backed implementation of [`EnvironmentStore`]. One JSON file holds the
//! whole environment set (small data — simplicity over incrementality). An
//! in-memory `RwLock` mirror serves reads so they never hit disk; the mirror is
//! updated only after a successful atomic write (clone-then-commit, design §R7).
//! The array is stored in user order (no sorting).

use std::path::PathBuf;
use std::sync::RwLock;

use crate::error::CoreError;
use crate::persist::{atomic_write_json, read_json_or_recover, Envelope};

use super::{validate_env_name, Environment, EnvironmentStore};

pub struct FileEnvironmentStore {
    path: PathBuf,
    inner: RwLock<Vec<Environment>>,
    /// Files quarantined as corrupt during `load` (moved to `<name>.corrupt`).
    recovered: Vec<PathBuf>,
}

impl FileEnvironmentStore {
    pub fn load(path: PathBuf) -> Result<Self, CoreError> {
        let mut recovered = Vec::new();
        let mut list: Vec<Environment> = read_json_or_recover(&path, &mut recovered)?;
        // A hand-edited file may contain duplicate names; the store relies on
        // name uniqueness. Keep the first occurrence of each name.
        let mut seen = std::collections::HashSet::new();
        list.retain(|e| seen.insert(e.name.clone()));
        Ok(Self { path, inner: RwLock::new(list), recovered })
    }

    /// Files quarantined as corrupt during `load`, so the caller can surface a
    /// "recovered from a corrupt file" notice. Empty on a clean load.
    pub fn recovered_files(&self) -> &[PathBuf] {
        &self.recovered
    }

    /// Serialize the given list to disk in its (user-meaningful) order.
    fn persist(&self, list: &[Environment]) -> Result<(), CoreError> {
        if let Some(profile) = self.path.parent() {
            crate::catalog::storage::require_ready(&profile.join("collections"))?;
        }
        atomic_write_json(&self.path, &Envelope::new(list))
    }
}

impl EnvironmentStore for FileEnvironmentStore {
    fn list(&self) -> Vec<Environment> {
        self.inner.read().expect("env store lock poisoned").clone()
    }

    fn get(&self, name: &str) -> Option<Environment> {
        self.inner
            .read()
            .expect("env store lock poisoned")
            .iter()
            .find(|e| e.name == name)
            .cloned()
    }

    fn upsert(&self, env: Environment) -> Result<(), CoreError> {
        validate_env_name(&env.name)?;
        let mut guard = self.inner.write().expect("env store lock poisoned");
        let mut next = guard.clone();
        match next.iter_mut().find(|e| e.name == env.name) {
            Some(slot) => *slot = Environment { postman_source: slot.postman_source, ..env },
            None => next.push(env),
        }
        self.persist(&next)?;
        *guard = next;
        Ok(())
    }

    fn rename(&self, previous: &str, env: Environment) -> Result<(), CoreError> {
        let mut guard = self.inner.write().expect("env store lock poisoned");
        let mut next = guard.clone();
        super::rename_in_place(&mut next, previous, env)?;
        self.persist(&next)?;
        *guard = next;
        Ok(())
    }

    fn merge_import(&self, imported: Vec<Environment>) -> Result<(u32, u32), CoreError> {
        if imported.is_empty() {
            return Ok((0, 0));
        }
        let pending = self.prepare_import(imported)?;
        self.persist(&pending.next)?;
        Ok(pending.publish())
    }

    fn prepare_import(&self, imported: Vec<Environment>) -> Result<super::PendingImport<'_>, CoreError> {
        super::PendingImport::new(self.inner.write().expect("env store lock poisoned"), imported)
    }

    fn delete(&self, name: &str) -> Result<(), CoreError> {
        let mut guard = self.inner.write().expect("env store lock poisoned");
        if !guard.iter().any(|e| e.name == name) {
            return Ok(()); // idempotent; no disk write needed
        }
        let next: Vec<Environment> =
            guard.iter().filter(|e| e.name != name).cloned().collect();
        self.persist(&next)?;
        *guard = next;
        Ok(())
    }

    fn reorder(&self, names: &[String]) -> Result<(), CoreError> {
        let mut guard = self.inner.write().expect("env store lock poisoned");
        let next = super::reordered(&guard, names)?;
        self.persist(&next)?;
        *guard = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str, kv: &[(&str, &str)]) -> Environment {
        Environment {
            name: name.to_string(),
            variables: kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            color: None,
            postman_source: None,
        }
    }

    #[test]
    fn rename_keeps_the_stored_source_and_position_without_overwriting_other_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        let mut dev = env("dev", &[]);
        dev.postman_source = Some(uuid::Uuid::new_v4());
        let qa = env("qa", &[]);
        store.merge_import(vec![dev.clone(), qa.clone()]).unwrap();
        let mut local = env("local", &[("host", "edited")]);
        assert!(store.rename("missing", local.clone()).is_err());
        assert!(store.rename("dev", qa.clone()).is_err());
        assert!(store.rename("dev", env("", &[])).is_err());
        assert_eq!(store.list(), [dev.clone(), qa.clone()]);

        store.rename("dev", local.clone()).unwrap();
        local.postman_source = dev.postman_source;
        assert_eq!(FileEnvironmentStore::load(path).unwrap().list(), [local, qa]);
    }

    #[test]
    fn import_keeps_order_and_local_values_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        let mut prod = env("prod", &[("host", "old"), ("local", "kept")]);
        prod.color = Some("red".into());
        store.upsert(prod).unwrap();
        store.upsert(env("dev", &[])).unwrap();

        let counts = store.merge_import(vec![
            env("qa", &[]),
            env("prod", &[("host", "new"), ("port", "443")]),
            Environment { color: Some("blue".into()), ..env("dev", &[]) },
        ]).unwrap();
        assert_eq!(counts, (1, 2));
        let restored = FileEnvironmentStore::load(path).unwrap().list();
        assert_eq!(restored, store.list());
        assert_eq!(restored.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["prod", "dev", "qa"]);
        assert_eq!(restored[0].color.as_deref(), Some("red"));
        assert_eq!(restored[1].color.as_deref(), Some("blue"));
        let vars: Vec<_> = restored[0].variables.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(vars, [("host", "new"), ("local", "kept"), ("port", "443")]);
    }

    #[test]
    fn import_validates_the_entire_batch_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        assert_eq!(store.merge_import(vec![]).unwrap(), (0, 0));
        assert!(store.merge_import(vec![env("valid", &[]), env("", &[])]).is_err());
        assert!(store.list().is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn failed_import_write_does_not_publish_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        store.upsert(env("keep", &[])).unwrap();
        // A directory in the temporary file's place blocks the atomic write.
        std::fs::create_dir(dir.path().join("environments.json.tmp")).unwrap();
        assert!(store.merge_import(vec![env("new", &[])]).is_err());
        assert_eq!(store.list(), [env("keep", &[])]);
        assert_eq!(FileEnvironmentStore::load(path).unwrap().list(), store.list());
    }

    #[test]
    fn color_persists_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        store
            .upsert(Environment { name: "prod".into(), variables: Default::default(), color: Some("red".into()), postman_source: None })
            .unwrap();
        drop(store);
        let store2 = FileEnvironmentStore::load(path).unwrap();
        assert_eq!(store2.get("prod").unwrap().color, Some("red".to_string()));
    }

    #[test]
    fn missing_color_deserializes_as_none() {
        // A pre-color environments.json must still load (color defaults to None).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        // Hand-write a v1 envelope WITHOUT the color field.
        let raw = r#"{"schema_version":1,"data":[{"name":"prod","variables":{}}]}"#;
        std::fs::write(&path, raw).unwrap();
        let store = FileEnvironmentStore::load(path).unwrap();
        assert_eq!(store.get("prod").unwrap().color, None);
    }

    #[test]
    fn upsert_then_reload_sees_env() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        store.upsert(env("prod", &[("host", "api:443")])).unwrap();

        // Simulate a restart: drop + reconstruct from the same path.
        drop(store);
        let store2 = FileEnvironmentStore::load(path).unwrap();
        assert_eq!(store2.get("prod").unwrap().variables.get("host"), Some(&"api:443".to_string()));
    }

    #[test]
    fn delete_persists_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        store.upsert(env("a", &[])).unwrap();
        store.upsert(env("b", &[])).unwrap();
        store.delete("a").unwrap();

        let store2 = FileEnvironmentStore::load(path).unwrap();
        assert!(store2.get("a").is_none());
        assert!(store2.get("b").is_some());
    }

    #[test]
    fn cold_boot_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileEnvironmentStore::load(dir.path().join("environments.json")).unwrap();
        assert!(store.list().is_empty());
    }

    #[test]
    fn corrupt_file_is_quarantined_and_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        std::fs::write(&path, b"{ not valid json").unwrap();
        // Must not brick: start empty, move the corrupt file aside, record it.
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        assert!(store.list().is_empty(), "starts empty rather than erroring");
        assert!(!path.exists(), "the corrupt file was moved aside");
        assert_eq!(store.recovered_files().len(), 1, "the corrupt file was recorded");
    }

    #[test]
    fn rejects_invalid_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileEnvironmentStore::load(dir.path().join("environments.json")).unwrap();
        assert!(store.upsert(env("", &[])).is_err());
    }

    #[test]
    fn order_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        for n in ["b", "a", "c"] {
            store.upsert(env(n, &[])).unwrap();
        }
        store.reorder(&["c".into(), "b".into(), "a".into()]).unwrap();
        drop(store);
        let store2 = FileEnvironmentStore::load(path).unwrap();
        let names: Vec<_> = store2.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["c", "b", "a"]);
    }

    #[test]
    fn upsert_existing_keeps_position() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path).unwrap();
        for n in ["a", "b", "c"] {
            store.upsert(env(n, &[])).unwrap();
        }
        store.upsert(env("b", &[("k", "v")])).unwrap();
        let names: Vec<_> = store.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["a", "b", "c"]);
    }

    #[test]
    fn legacy_file_loads_in_file_order() {
        // Pre-reorder files were written alphabetically; their array order
        // simply becomes the initial user order. No migration.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let raw = r#"{"schema_version":1,"data":[{"name":"local","variables":{}},{"name":"prod","variables":{}}]}"#;
        std::fs::write(&path, raw).unwrap();
        let store = FileEnvironmentStore::load(path).unwrap();
        let names: Vec<_> = store.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["local", "prod"]);
    }

    #[test]
    fn load_dedups_duplicate_names_keeping_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let raw = r#"{"schema_version":1,"data":[{"name":"a","variables":{"k":"first"}},{"name":"a","variables":{"k":"second"}},{"name":"b","variables":{}}]}"#;
        std::fs::write(&path, raw).unwrap();
        let store = FileEnvironmentStore::load(path).unwrap();
        let names: Vec<_> = store.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(store.get("a").unwrap().variables.get("k"), Some(&"first".to_string()));
    }

    #[test]
    fn var_order_survives_reload() {
        // Insertion order of variables must round-trip through serde (HashMap would
        // shuffle). 8 keys in a deliberately non-alphabetical order so a HashMap
        // could not pass by luck.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("environments.json");
        let store = FileEnvironmentStore::load(path.clone()).unwrap();
        let ordered = [
            ("zeta", "1"), ("alpha", "2"), ("mu", "3"), ("beta", "4"),
            ("kappa", "5"), ("delta", "6"), ("iota", "7"), ("nu", "8"),
        ];
        store.upsert(env("prod", &ordered)).unwrap();
        drop(store);
        let store2 = FileEnvironmentStore::load(path).unwrap();
        let keys: Vec<String> = store2.get("prod").unwrap().variables.keys().cloned().collect();
        assert_eq!(keys, ordered.iter().map(|(k, _)| k.to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn reorder_rejects_set_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileEnvironmentStore::load(dir.path().join("environments.json")).unwrap();
        store.upsert(env("a", &[])).unwrap();
        store.upsert(env("b", &[])).unwrap();
        assert!(store.reorder(&["a".into()]).is_err());
        assert!(store.reorder(&["a".into(), "ghost".into()]).is_err());
        let names: Vec<_> = store.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["a", "b"]);
    }
}
