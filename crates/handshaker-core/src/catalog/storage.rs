//! Atomic publication of collection versions, permission updates and receipts.
//! A durable redo record is the commit point. Startup finishes it before loading
//! any collections. Until then neither root is published through the store.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

use super::{
    digest, recovery_required, settings_unreadable, storage_error, versions, walk, Code, Result,
    WireError,
};
use crate::{
    collections::{Collection, CollectionId, Item},
    error::CoreError,
    mcp::{load_mcp_config, mcp_config_path, store_mcp_config, McpConfig},
    persist::{atomic_write_bytes, atomic_write_json, read_json, stage_json, Envelope, StagedFile},
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Stamps {
    root: Uuid,
    requests: BTreeMap<Uuid, Uuid>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    #[serde(flatten)]
    pub collection: Collection,
    #[serde(default)]
    catalog_stamps: Stamps,
}

/// User navigation and usage must not invalidate an edit or a send grant.
pub fn content(value: &Collection) -> String {
    digest(&authored(value))
}

pub(super) fn authored(value: &Collection) -> Collection {
    fn strip(items: &mut [Item]) {
        for item in items {
            match item {
                Item::Folder(f) => {
                    f.expanded = false;
                    strip(&mut f.items)
                }
                Item::Request(r) => {
                    r.use_count = 0;
                    r.last_used_at = None;
                }
            }
        }
    }
    let mut clean = value.clone();
    strip(&mut clean.items);
    clean.expanded = false;
    clean
}

fn semantics(c: &Collection) -> BTreeMap<Uuid, String> {
    let context = digest(&(
        c.id,
        &c.variables,
        &c.auth,
        c.default_tls,
        c.skip_tls_verify,
    ));
    let mut result = BTreeMap::new();
    walk(&c.items, &mut |i| {
        if let Item::Request(req) = i {
            result.insert(req.id.0, digest(&(&context, &req.template)));
        }
    });
    result
}
impl Record {
    pub fn legacy(collection: Collection) -> Self {
        Self {
            collection,
            catalog_stamps: Stamps::default(),
        }
    }
    pub fn revision(&self) -> String {
        digest(&(self.catalog_stamps.root, content(&self.collection)))
    }
    pub fn updated(old: Option<&Self>, collection: Collection) -> Self {
        if let Some(r) = old {
            if content(&r.collection) == content(&collection) {
                return Self {
                    collection,
                    catalog_stamps: r.catalog_stamps.clone(),
                };
            }
        }
        let prior = old.map(|r| semantics(&r.collection)).unwrap_or_default();
        let requests = semantics(&collection)
            .into_iter()
            .map(|(id, hash)| {
                let stamp = if prior.get(&id) == Some(&hash) {
                    old.and_then(|r| r.catalog_stamps.requests.get(&id).copied())
                        .unwrap_or_default()
                } else {
                    Uuid::new_v4()
                };
                (id, stamp)
            })
            .collect();
        Self {
            collection,
            catalog_stamps: Stamps {
                root: Uuid::new_v4(),
                requests,
            },
        }
    }
}

/// A grant compares identity, generation and content against one immutable view.
/// An ambiguous UUID cannot be approved, even on a legacy profile.
pub fn execution_keys(records: &[Record]) -> BTreeMap<Uuid, String> {
    let mut keys = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for r in records {
        let hashes = semantics(&r.collection);
        walk(&r.collection.items, &mut |it| {
            let id = it.id().0;
            if !seen.insert(id) {
                keys.remove(&id);
                return;
            }
            if let Some(hash) = hashes.get(&id) {
                let stamp = r
                    .catalog_stamps
                    .requests
                    .get(&id)
                    .copied()
                    .unwrap_or_default();
                keys.insert(id, digest(&(r.collection.id, id, stamp, hash)));
            }
        });
    }
    keys
}
pub fn bind(config: &mut McpConfig, keys: &BTreeMap<Uuid, String>) {
    let approved = config.approvals.get_or_insert_with(|| keys.clone());
    config
        .allowed_request_ids
        .retain(|id| keys.contains_key(id) && approved.get(id) == keys.get(id));
    approved.retain(|id, _| config.allowed_request_ids.contains(id));
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub digest: String,
    pub reply: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Batch {
    pub before: Vec<Record>,
    pub after: Vec<Record>,
    pub config: McpConfig,
    pub operation_id: Uuid,
    pub receipt: Receipt,
    pub version: Option<Uuid>,
    pub reason: String,
    /// Full replacement for a mixed import. Kept in the redo journal only,
    /// never in collection versions or their index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environments: Vec<crate::env::Environment>,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    #[serde(flatten)]
    batch: Batch,
    #[serde(default)]
    manifest: Option<versions::Version>,
    #[serde(default)]
    next_index: Option<versions::Index>,
    // Legacy journals always publish their captured permission changes.
    #[serde(default)]
    config_unchanged: bool,
}

pub(super) fn private(dir: &Path) -> std::result::Result<(), CoreError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(dir)
        .map_err(|_| CoreError::Persistence("Cannot create catalog storage".into()))
}
fn receipt_path(profile: &Path, id: Uuid) -> PathBuf {
    profile
        .join("agent-catalog/receipts")
        .join(format!("{id}.json"))
}
pub fn receipt(profile: &Path, id: Uuid) -> Result<Option<Receipt>> {
    let path = receipt_path(profile, id);
    if !path.try_exists().map_err(|_| storage_error())? {
        return Ok(None);
    }
    read_json(&path).map(Some).map_err(|_| storage_error())
}
pub(super) fn remove(path: &Path) -> std::result::Result<(), CoreError> {
    match crate::persist::retry_shared(|| fs::remove_file(path)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(CoreError::Persistence("Cannot remove catalog file".into())),
    }
}
pub fn pending(dir: &Path) -> PathBuf {
    dir.join(".catalog-commit")
}

fn removed_roots(batch: &Batch) -> impl Iterator<Item = CollectionId> + '_ {
    batch
        .before
        .iter()
        .map(|r| r.collection.id)
        .filter(move |id| !batch.after.iter().any(|r| r.collection.id == *id))
}

// Make every replacement writable and durable before committing either store.
// On failure the stages drop without touching the old files or leaving a journal.
fn stage_import(dir: &Path, journal: &Journal) -> std::result::Result<Vec<StagedFile>, CoreError> {
    let batch = &journal.batch;
    let profile = dir
        .parent()
        .ok_or_else(|| CoreError::Persistence("Missing catalog profile".into()))?;
    let mut files = Vec::new();
    if !batch.environments.is_empty() {
        files.push(stage_json(
            &profile.join("environments.json"),
            &Envelope::new(&batch.environments),
        )?);
    }
    for r in &batch.after {
        let path = dir.join(format!("{}.json", r.collection.id.0));
        files.push(stage_json(&path, &Envelope::new(r))?);
    }
    if !journal.config_unchanged {
        files.push(stage_json(
            &mcp_config_path(profile),
            &Envelope::new(&batch.config),
        )?);
    }
    if let Some(index) = &journal.next_index {
        files.push(index.stage(profile)?);
    }
    Ok(files)
}

// Rename can still fail, for example if another process locked a destination.
// Undo only the replacements made by this attempt. If rollback is interrupted,
// the journal remains authoritative and startup completes the entire import.
fn publish_import(
    dir: &Path,
    journal: &Journal,
    files: Vec<StagedFile>,
) -> std::result::Result<(), CoreError> {
    let profile = dir
        .parent()
        .ok_or_else(|| CoreError::Persistence("Missing catalog profile".into()))?;
    let mut replaced = Vec::new();
    let removals =
        removed_roots(&journal.batch).map(|id| (dir.join(format!("{}.json", id.0)), None));
    let replacements = files
        .into_iter()
        .map(|file| (file.path().to_owned(), Some(file)));
    let result = removals.chain(replacements).try_for_each(|(path, file)| {
        let previous = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(CoreError::Persistence(format!(
                    "read {}: {e}",
                    path.display()
                )))
            }
        };
        match file {
            Some(file) => file.publish()?,
            None => remove(&path)?,
        }
        replaced.push((path, previous));
        Ok(())
    });
    if let Err(error) = result {
        for (path, previous) in replaced.into_iter().rev() {
            match previous {
                Some(bytes) => atomic_write_bytes(&path, &bytes)?,
                None => remove(&path)?,
            }
        }
        remove(&pending(dir))?;
        versions::clean_staged(profile)?;
        return Err(error);
    }
    if let Some(index) = &journal.next_index {
        index.finish_commit(profile);
    }
    remove(&pending(dir))
}

fn apply(dir: &Path, journal: &Journal) -> std::result::Result<(), CoreError> {
    let batch = &journal.batch;
    let profile = dir
        .parent()
        .ok_or_else(|| CoreError::Persistence("Missing catalog profile".into()))?;
    let file = |cid: CollectionId| dir.join(format!("{}.json", cid.0));
    if !batch.environments.is_empty() {
        atomic_write_json(
            &profile.join("environments.json"),
            &Envelope::new(&batch.environments),
        )?;
    }
    for r in &batch.after {
        atomic_write_json(&file(r.collection.id), &Envelope::new(r))?;
    }
    for id in removed_roots(batch) {
        remove(&file(id))?;
    }
    if !journal.config_unchanged {
        store_mcp_config(profile, &batch.config)?;
    }
    if versions::is_agent(&batch.reason) {
        atomic_write_json(
            &receipt_path(profile, batch.operation_id),
            &Envelope::new(&batch.receipt),
        )?;
    }
    versions::publish(
        profile,
        batch,
        journal.manifest.as_ref(),
        journal.next_index.as_ref(),
    )?;
    remove(&pending(dir))
}

pub fn require_ready(dir: &Path) -> std::result::Result<(), CoreError> {
    if pending(dir).try_exists().unwrap_or(true) {
        return Err(CoreError::RecoveryRequired);
    }
    Ok(())
}

pub fn recover(dir: &Path) -> std::result::Result<(), CoreError> {
    let path = pending(dir);
    if path
        .try_exists()
        .map_err(|_| CoreError::Persistence("Cannot check pending catalog change".into()))?
    {
        let journal: Journal = read_json(&path)?;
        let profile = dir
            .parent()
            .ok_or_else(|| CoreError::Persistence("Missing catalog profile".into()))?;
        versions::recover_payload(
            profile,
            &journal.batch,
            journal.manifest.as_ref(),
            journal.next_index.as_ref(),
        )?;
        apply(dir, &journal)?;
    }
    // A temp journal was never committed and may contain private templates.
    let temp = dir.join(".catalog-commit.tmp");
    if temp.is_file() {
        remove(&temp)?;
    }
    if let Some(profile) = dir.parent() {
        versions::clean_staged(profile)?;
    }
    Ok(())
}

/// A failed commit either removed its journal, which allows later writes, or left
/// it for startup to finish.
fn unfinished(dir: &Path) -> WireError {
    match require_ready(dir) {
        Ok(()) => storage_error(),
        Err(_) => recovery_required(),
    }
}

pub fn commit(
    dir: &Path,
    map: &mut HashMap<CollectionId, Record>,
    batch: Batch,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let profile = dir.parent().ok_or_else(storage_error)?;
    require_ready(dir).map_err(|_| recovery_required())?;
    versions::clean_staged(profile).map_err(|_| storage_error())?;
    for r in &batch.before {
        if map.get(&r.collection.id) != Some(r) {
            return Err(super::conflict("stale_revision", "/expected_revision"));
        }
    }
    for r in &batch.after {
        if map.contains_key(&r.collection.id)
            && !batch
                .before
                .iter()
                .any(|o| o.collection.id == r.collection.id)
        {
            return Err(super::conflict("stale_revision", "/collection_id"));
        }
    }
    if versions::is_agent(&batch.reason) {
        let root = profile.join("agent-catalog");
        private(&root).map_err(|_| storage_error())?;
        private(&root.join("receipts")).map_err(|_| storage_error())?;
    }
    let mut current = load_mcp_config(profile).map_err(|_| settings_unreadable())?;
    // Resolving an empty allowlist can materialize an empty approvals map.
    // Leave an untouched disabled profile on disk exactly as it was.
    if !current.enabled
        && current.allowed_request_ids.is_empty()
        && current.approvals.is_none()
        && batch
            .config
            .approvals
            .as_ref()
            .is_some_and(BTreeMap::is_empty)
    {
        current.approvals = Some(BTreeMap::new());
    }
    let config_unchanged = current == batch.config;
    let next_index = versions::prepare(profile, &batch, map).map_err(|_| {
        let _ = versions::clean_staged(profile);
        storage_error()
    })?;
    if cancelled() {
        let _ = versions::clean_staged(profile);
        return Err(WireError::new(Code::Cancelled, "Cancelled"));
    }
    let journal = Journal {
        batch,
        manifest: None,
        next_index,
        config_unchanged,
    };
    let staged = (journal.batch.reason == "import")
        .then(|| stage_import(dir, &journal))
        .transpose()
        .map_err(|_| {
            let _ = versions::clean_staged(profile);
            storage_error()
        })?;
    atomic_write_json(&pending(dir), &Envelope::new(&journal)).map_err(|_| {
        let _ = versions::clean_staged(profile);
        unfinished(dir)
    })?;
    if let Some(files) = staged {
        publish_import(dir, &journal, files)
    } else {
        apply(dir, &journal)
    }
    .map_err(|_| unfinished(dir))?;
    let batch = journal.batch;
    for old in batch.before {
        map.remove(&old.collection.id);
    }
    for r in batch.after {
        map.insert(r.collection.id, r);
    }
    Ok(())
}
