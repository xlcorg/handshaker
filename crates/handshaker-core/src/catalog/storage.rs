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

use super::{digest, storage_error, versions, walk, Code, Result, WireError};
use crate::{
    collections::{Collection, CollectionId, Item},
    error::CoreError,
    mcp::{load_mcp_config, store_mcp_config, McpConfig},
    persist::{atomic_write_json, read_json, Envelope},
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
fn apply(dir: &Path, journal: &Journal) -> std::result::Result<(), CoreError> {
    let batch = &journal.batch;
    let profile = dir
        .parent()
        .ok_or_else(|| CoreError::Persistence("Missing catalog profile".into()))?;
    let file = |cid: CollectionId| dir.join(format!("{}.json", cid.0));
    for r in &batch.after {
        atomic_write_json(&file(r.collection.id), &Envelope::new(r))?;
    }
    for old in &batch.before {
        if !batch
            .after
            .iter()
            .any(|r| r.collection.id == old.collection.id)
        {
            remove(&file(old.collection.id))?;
        }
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
        return Err(CoreError::Persistence(
            "Restart Handshaker to recover the pending catalog change.".into(),
        ));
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

pub fn commit(
    dir: &Path,
    map: &mut HashMap<CollectionId, Record>,
    batch: Batch,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let profile = dir.parent().ok_or_else(storage_error)?;
    require_ready(dir).map_err(|_| storage_error())?;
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
    let mut current = load_mcp_config(profile).map_err(|_| storage_error())?;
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
    atomic_write_json(&pending(dir), &Envelope::new(&journal)).map_err(|_| {
        let _ = versions::clean_staged(profile);
        storage_error()
    })?;
    apply(dir, &journal).map_err(|_| storage_error())?;
    let batch = journal.batch;
    for old in batch.before {
        map.remove(&old.collection.id);
    }
    for r in batch.after {
        map.insert(r.collection.id, r);
    }
    Ok(())
}
