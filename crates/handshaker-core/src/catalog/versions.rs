//! Private, profile-scoped checkpoints. Callers hold the same lock as catalog writes.
//! The index determines which payloads are committed. A staged file is never sufficient.
use super::{
    digest, history, schema,
    storage::{self, Batch, Record},
    timestamp, walk,
};
use crate::{
    collections::Item,
    error::CoreError,
    persist::{atomic_write_json, read_json, Envelope},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, CoreError>;
const PER_COLLECTION: usize = 50;
const PROFILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Version {
    pub id: Uuid,
    pub operation_id: Uuid,
    pub created_at_ms: u64,
    pub actor: String,
    pub reason: String,
    pub label: Option<String>,
    pub kind: String,
    pub bytes: u64,
    pub targets: Vec<Target>,
    pub counts: BTreeMap<String, usize>,
    pub deleted: Vec<Deleted>,
    checksum: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Target {
    pub id: Uuid,
    pub name: String,
    /// None means the collection was absent on this side of the change.
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Deleted {
    pub collection_id: Uuid,
    pub id: Uuid,
    pub name: String,
    pub folder: bool,
    pub parent_id: Option<Uuid>,
    pub position: usize,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Index {
    // Newest first. Order transactions even when their timestamps are identical.
    versions: Vec<Version>,
    tombstones: BTreeMap<Uuid, String>,
    // Retry an interrupted prune without bringing the evicted entries back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    retired: Vec<Uuid>,
}

fn invalid() -> CoreError {
    CoreError::Persistence("Collection history is unavailable or damaged.".into())
}

fn index_path(profile: &Path) -> PathBuf {
    profile.join("agent-catalog/history.json")
}

fn payload(profile: &Path, id: Uuid) -> PathBuf {
    profile
        .join("agent-catalog/versions")
        .join(format!("{id}.json"))
}

fn staged(profile: &Path) -> PathBuf {
    profile.join("agent-catalog/.staged-version")
}

// Only this profile's single writer can own the marker. Never enumerate
// backups to find an orphan, since older releases share the directory.
pub(super) fn clean_staged(profile: &Path) -> Result<()> {
    let marker = staged(profile);
    if !marker.try_exists().map_err(|_| invalid())? {
        return Ok(());
    }
    storage::require_ready(&profile.join("collections"))?;
    let id: Uuid = read_json(&marker).map_err(|_| invalid())?;
    let index: Index = crate::persist::read_json_or_default(&index_path(profile))?;
    let path = payload(profile, id);
    if !index.versions.iter().any(|entry| entry.id == id)
        && path.try_exists().map_err(|_| invalid())?
    {
        // Only modern snapshots contain a plain list of records.
        read_json::<Vec<Record>>(&path).map_err(|_| invalid())?;
        storage::remove(&path)?;
    }
    storage::remove(&path.with_extension("json.tmp"))?;
    storage::remove(&marker)
}

impl Version {
    fn touches(&self, id: Uuid) -> bool {
        self.targets.iter().any(|target| target.id == id)
    }

    fn checksum(&self, roots: &[Record]) -> String {
        if self.kind == "legacy" {
            return digest(&roots);
        }
        // Bind absence markers and selectable deleted subtrees to this payload too.
        digest(&(
            self.id,
            self.operation_id,
            &self.targets,
            &self.deleted,
            roots,
        ))
    }

    fn verify(&self, roots: &[Record]) -> Result<()> {
        let targets = self.targets.iter().map(|t| t.id).collect::<HashSet<_>>();
        let mut revisions = self
            .targets
            .iter()
            .filter_map(|t| t.before.as_ref().map(|rev| (t.id, rev)))
            .collect::<BTreeMap<_, _>>();
        if self.targets.is_empty()
            || targets.len() != self.targets.len()
            || revisions.len() != roots.len()
            || roots
                .iter()
                .any(|r| revisions.remove(&r.collection.id.0) != Some(&r.revision()))
            || self.checksum != self.checksum(roots)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl Index {
    fn read(profile: &Path) -> Result<Self> {
        let path = index_path(profile);
        if path.try_exists().map_err(|_| invalid())? {
            let mut index: Self = read_json(&path).map_err(|_| invalid())?;
            if index
                .retired
                .iter()
                .any(|id| index.versions.iter().any(|v| v.id == *id))
            {
                return Err(invalid());
            }
            index.collect_retired(profile);
            return Ok(index);
        }
        // Older agents wrote payloads directly. Index only confirmed commits once.
        let mut index = Self::default();
        let dir = profile.join("agent-catalog/versions");
        if dir.is_dir() {
            for file in fs::read_dir(dir).map_err(|_| invalid())? {
                let path = file.map_err(|_| invalid())?.path();
                if path.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                if let Some(id) = path
                    .file_stem()
                    .and_then(|x| x.to_str())
                    .and_then(|s| s.parse().ok())
                {
                    if let Ok((entry, _)) = legacy(profile, id) {
                        index.versions.push(entry);
                    }
                }
            }
        }
        if !index.versions.is_empty() {
            index
                .versions
                .sort_by_key(|v| std::cmp::Reverse(v.created_at_ms));
            index.write(profile)?;
        }
        Ok(index)
    }

    fn write(&self, profile: &Path) -> Result<()> {
        atomic_write_json(&index_path(profile), &Envelope::new(self))
    }

    fn prune(&mut self, max_count: usize, max_bytes: u64) -> Vec<Uuid> {
        let mut evicted = vec![];
        let mut counts = BTreeMap::<Uuid, usize>::new();
        let mut bytes = 0u64;
        let mut over_budget = false;
        let mut agents = HashSet::new();
        self.versions.retain(|version| {
            if version.kind == "legacy" {
                return true;
            }
            let slot = version.kind == "agent";
            let superseded = slot && version.targets.iter().any(|t| agents.contains(&t.id));
            if version.actor == "agent" {
                agents.extend(version.targets.iter().map(|target| target.id));
            }
            let full = !slot
                && version
                    .targets
                    .iter()
                    .any(|t| counts.get(&t.id).copied().unwrap_or_default() >= max_count);
            if !superseded && !full && bytes > 0 {
                over_budget |= bytes.saturating_add(version.bytes) > max_bytes;
            }
            if superseded || full || over_budget {
                evicted.push(version.id);
                return false;
            }
            bytes = bytes.saturating_add(version.bytes);
            if !slot {
                for t in &version.targets {
                    *counts.entry(t.id).or_default() += 1;
                }
            }
            true
        });
        evicted
    }

    fn collect_retired(&mut self, profile: &Path) {
        self.retired
            .retain(|id| storage::remove(&payload(profile, *id)).is_err());
    }

    fn commit(&mut self, profile: &Path, removed: Vec<Uuid>) -> Result<()> {
        let targets = self
            .versions
            .iter()
            .flat_map(|v| v.targets.iter().map(|t| t.id))
            .collect::<HashSet<_>>();
        self.tombstones.retain(|id, _| targets.contains(id));
        self.retired.extend(removed);
        self.write(profile)?;
        // A crash here leaves an indexed snapshot. Cleanup preserves it.
        let _ = storage::remove(&staged(profile));
        self.collect_retired(profile);
        Ok(())
    }
}

fn targets(before: &[Record], after: &[Record]) -> Vec<Target> {
    let mut by_id = BTreeMap::new();
    for r in before {
        let id = r.collection.id.0;
        by_id.insert(
            id,
            Target {
                id,
                name: r.collection.name.clone(),
                before: Some(r.revision()),
                after: None,
            },
        );
    }
    for r in after {
        let id = r.collection.id.0;
        by_id
            .entry(id)
            .or_insert_with(|| Target {
                id,
                name: r.collection.name.clone(),
                before: None,
                after: None,
            })
            .after = Some(r.revision());
    }
    by_id.into_values().collect()
}

// Only list the outermost removed nodes. Checking all surviving roots first
// prevents a transfer from looking like a deletion in the source collection.
fn deleted(before: &[Record], after: &[Record]) -> Vec<Deleted> {
    fn visit(
        items: &[Item],
        collection_id: Uuid,
        parent_id: Option<Uuid>,
        live: &HashSet<Uuid>,
        result: &mut Vec<Deleted>,
    ) {
        for (position, item) in items.iter().enumerate() {
            let id = item.id().0;
            if !live.contains(&id) {
                result.push(Deleted {
                    collection_id,
                    id,
                    name: item.name().into(),
                    folder: matches!(item, Item::Folder(_)),
                    parent_id,
                    position,
                });
            } else if let Item::Folder(folder) = item {
                visit(&folder.items, collection_id, Some(id), live, result);
            }
        }
    }
    let mut live = HashSet::new();
    let mut roots = HashSet::new();
    for r in after {
        roots.insert(r.collection.id);
        walk(&r.collection.items, &mut |i| {
            live.insert(i.id().0);
        });
    }
    let mut result = vec![];
    for r in before {
        if roots.contains(&r.collection.id) {
            visit(
                &r.collection.items,
                r.collection.id.0,
                None,
                &live,
                &mut result,
            );
        }
    }
    result
}

pub(super) fn is_agent(reason: &str) -> bool {
    schema::TOOLS.contains(&reason)
}

fn stage(
    profile: &Path,
    id: Uuid,
    operation_id: Uuid,
    reason: &str,
    before: &[Record],
    after: &[Record],
    label: Option<String>,
) -> Result<Version> {
    let agent = is_agent(reason);
    let kind = if reason == "manual" {
        "manual"
    } else if reason == "edit_collection" && !history::structural(before, after) {
        "agent"
    } else {
        "automatic"
    };
    storage::private(&profile.join("agent-catalog"))?;
    storage::private(&profile.join("agent-catalog/versions"))?;
    let path = payload(profile, id);
    if path.try_exists().map_err(|_| invalid())?
        || path
            .with_extension("json.tmp")
            .try_exists()
            .map_err(|_| invalid())?
    {
        return Err(invalid());
    }
    atomic_write_json(&staged(profile), &Envelope::new(id))?;
    atomic_write_json(&path, &Envelope::new(before))?;
    let mut entry = Version {
        id,
        operation_id,
        created_at_ms: timestamp(),
        actor: if agent { "agent" } else { "user" }.into(),
        reason: reason.into(),
        label,
        kind: kind.into(),
        bytes: fs::metadata(path).map_err(|_| invalid())?.len(),
        targets: targets(before, after),
        counts: history::counts(before, after),
        // Undoing a restore replaces the whole state. A folder may have
        // disappeared while its children survived under a different parent.
        deleted: if reason == "restore" {
            Vec::new()
        } else {
            deleted(before, after)
        },
        checksum: String::new(),
    };
    entry.checksum = entry.checksum(before);
    Ok(entry)
}

// Read once under the profile lock before the journal commit. This way
// a corrupt index cannot strand a new transaction in recovery.
pub(super) fn begin(profile: &Path, batch: &Batch) -> Result<Option<Index>> {
    if batch.version.is_some() || batch.before.len() != batch.after.len() {
        return Index::read(profile).map(Some);
    }
    Ok(None)
}

pub(super) fn prepare(profile: &Path, batch: &Batch) -> Result<Option<Version>> {
    batch
        .version
        .map(|id| {
            stage(
                profile,
                id,
                batch.operation_id,
                &batch.reason,
                &batch.before,
                &batch.after,
                None,
            )
        })
        .transpose()
}

pub(super) fn discard(profile: &Path, id: Option<Uuid>) {
    if let Some(id) = id {
        if storage::remove(&payload(profile, id)).is_ok() {
            let _ = storage::remove(&staged(profile));
        }
    }
}

// Apply only after the transaction journal is durable. Replaying a journal after
// the index write is safe because each entry has an immutable version ID.
pub(super) fn publish(
    profile: &Path,
    batch: &Batch,
    version: Option<&Version>,
    index: Option<Index>,
) -> Result<()> {
    // During startup, read the index after publishing any legacy receipt.
    let mut index = match index {
        Some(i) => i,
        None => {
            let Some(recovered) = begin(profile, batch)? else {
                return Ok(());
            };
            recovered
        }
    };
    let live = batch
        .after
        .iter()
        .map(|r| r.collection.id.0)
        .collect::<HashSet<_>>();
    let mut dirty = false;
    for id in &live {
        dirty |= index.tombstones.remove(id).is_some();
    }
    for old in &batch.before {
        let id = old.collection.id.0;
        if !live.contains(&id) {
            let revision = batch.receipt.reply["revision"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| batch.operation_id.to_string());
            index.tombstones.insert(id, revision);
            dirty = true;
        }
    }
    if let Some(v) = version {
        if !index.versions.iter().any(|entry| entry.id == v.id) {
            index.versions.insert(0, v.clone());
            dirty = true;
        }
    }
    if dirty {
        let removed = index.prune(PER_COLLECTION, PROFILE_BYTES);
        index.commit(profile, removed)?;
    }
    Ok(())
}

pub(super) fn recover_payload(profile: &Path, batch: &Batch, version: &Version) -> Result<()> {
    if batch.version != Some(version.id) || version.operation_id != batch.operation_id {
        return Err(invalid());
    }
    version.verify(&batch.before)?;
    // A replay can reuse the staged payload if it is intact. The journal
    // also carries the complete preimage if the file was lost.
    let path = payload(profile, version.id);
    if read_json::<Vec<Record>>(&path).is_ok_and(|roots| version.verify(&roots).is_ok()) {
        return Ok(());
    }
    atomic_write_json(&path, &Envelope::new(&batch.before))
}

fn current(profile: &Path) -> Result<Index> {
    storage::require_ready(&profile.join("collections"))?;
    clean_staged(profile)?;
    Index::read(profile)
}

pub fn list(profile: &Path) -> Result<Vec<Version>> {
    Ok(current(profile)?.versions)
}

pub fn tombstones(profile: &Path) -> Result<BTreeMap<Uuid, String>> {
    Ok(current(profile)?.tombstones)
}

pub fn load(profile: &Path, id: Uuid) -> Result<(Version, Vec<Record>)> {
    let v = list(profile)?
        .into_iter()
        .find(|v| v.id == id)
        .ok_or_else(invalid)?;
    if v.kind == "legacy" {
        return legacy(profile, id);
    }
    let roots: Vec<Record> = read_json(&payload(profile, id)).map_err(|_| invalid())?;
    v.verify(&roots)?;
    Ok((v, roots))
}

pub fn save(profile: &Path, record: &Record, label: Option<String>) -> Result<Uuid> {
    let mut index = current(profile)?;
    let id = Uuid::new_v4();
    let roots = std::slice::from_ref(record);
    let label = label.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let version = stage(profile, id, Uuid::new_v4(), "manual", roots, roots, label)?;
    index.versions.insert(0, version);
    let removed = index.prune(PER_COLLECTION, PROFILE_BYTES);
    if let Err(error) = index.commit(profile, removed) {
        discard(profile, Some(id));
        return Err(error);
    }
    Ok(id)
}

pub fn clear(profile: &Path, collection: Option<Uuid>) -> Result<()> {
    let mut index = current(profile)?;
    let mut removed = vec![];
    index.versions.retain(|version| {
        if collection.map_or(true, |id| version.touches(id)) {
            removed.push(version.id);
            return false;
        }
        true
    });
    if !removed.is_empty() {
        index.commit(profile, removed)?;
    }
    if !index.retired.is_empty() {
        return Err(CoreError::Persistence(
            "Some collection history files could not be removed.".into(),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Legacy {
    version_id: Uuid,
    created_at_ms: u64,
    reason: String,
    revisions: Vec<String>,
    checksum: String,
    roots: Vec<Record>,
    targets: Value,
}

fn legacy(profile: &Path, id: Uuid) -> Result<(Version, Vec<Record>)> {
    let path = payload(profile, id);
    let old: Legacy = read_json(&path).map_err(|_| invalid())?;
    let reply = &old.targets;
    let operation_id =
        serde_json::from_value(reply["operation_id"].clone()).map_err(|_| invalid())?;
    let receipt = storage::receipt(profile, operation_id)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    if old.version_id != id
        || receipt.reply != *reply
        || reply["status"] != "committed"
        || reply["previous_version_id"].as_str() != Some(&id.to_string())
        || old.revisions.len() != old.roots.len()
        || !is_agent(&old.reason)
    {
        return Err(invalid());
    }
    let results = reply["targets"]
        .as_array()
        .map_or_else(|| std::slice::from_ref(reply), Vec::as_slice);
    if results.len() != old.roots.len() {
        return Err(invalid());
    }
    let mut targets = vec![];
    for (record, before) in old.roots.iter().zip(old.revisions) {
        let id = record.collection.id.0;
        let result = results
            .iter()
            .find(|r| r["collection_id"].as_str() == Some(&id.to_string()))
            .ok_or_else(invalid)?;
        let revision = result["revision"].as_str().ok_or_else(invalid)?;
        targets.push(Target {
            id,
            name: record.collection.name.clone(),
            before: Some(before),
            after: (old.reason != "delete_collection").then(|| revision.to_owned()),
        });
    }
    // A receipt for an old deletion proves that action completed, but a later
    // desktop recreation left no receipt. Absence alone cannot prove its revision.
    let version = Version {
        id,
        operation_id,
        created_at_ms: old.created_at_ms,
        actor: "agent".into(),
        reason: old.reason,
        label: None,
        kind: "legacy".into(),
        bytes: fs::metadata(path).map_err(|_| invalid())?.len(),
        targets,
        counts: serde_json::from_value(reply["counts"].clone()).unwrap_or_default(),
        deleted: vec![],
        checksum: old.checksum,
    };
    version.verify(&old.roots)?;
    Ok((version, old.roots))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        auth::SavedAuthConfig,
        catalog::storage::Receipt,
        collections::{Collection, CollectionId, Folder, ItemId},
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

    #[test]
    fn safety_slot_is_private_per_root_and_expires_on_the_next_agent_command() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let root = sample();
        let edit = |r: &Record| {
            let mut c = r.collection.clone();
            c.name.push('x');
            let next = Record::updated(Some(r), c);
            let id = commit(
                dir,
                batch(vec![r.clone()], vec![next.clone()], "edit_collection"),
            );
            (next, id)
        };
        let (root, first) = edit(&root);
        let (_, other) = edit(&sample());
        let manual = save(dir, &root, Some("  Before release   ".into())).unwrap();
        let (root, second) = edit(&root);
        assert!(load(dir, first).is_err());
        assert!(!payload(dir, first).exists());
        assert_eq!(
            load(dir, manual).unwrap().0.label.as_deref(),
            Some("Before release")
        );
        assert_eq!(load(dir, second).unwrap().0.kind, "agent");
        assert_eq!(list(dir).unwrap().len(), 3);
        let mut next = root.clone();
        next.collection.items.push(folder());
        let organized = commit(dir, batch(vec![root], vec![next], "edit_collection"));
        assert_eq!(load(dir, organized).unwrap().0.kind, "automatic");
        assert!(load(dir, second).is_err());
        assert!(load(dir, other).is_ok());
        assert_eq!(list(dir).unwrap().len(), 3);
        assert!(!fs::read_to_string(index_path(dir))
            .unwrap()
            .contains("never-copy-to-the-index"));
    }

    #[test]
    fn transfer_expires_together_and_targeted_clear_leaves_other_versions() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let mut a = sample();
        let b = sample();
        a.collection.items.push(folder());
        let mut next = vec![a.clone(), b.clone()];
        let item = next[0].collection.items.pop().unwrap();
        next[1].collection.items.push(item);
        let transfer = commit(
            dir,
            batch(vec![a.clone(), b.clone()], next.clone(), "transfer"),
        );
        let checkpoint = save(dir, &next[1], None).unwrap();
        let mut index = Index::read(dir).unwrap();
        assert_eq!(index.versions[1].targets.len(), 2);
        assert!(index.versions[1].deleted.is_empty());
        assert_eq!(index.prune(1, u64::MAX), vec![transfer]);
        let mut index = Index::read(dir).unwrap();
        assert_eq!(index.prune(50, 1), vec![transfer]);
        assert_eq!(index.versions[0].id, checkpoint);
        clear(dir, Some(a.collection.id.0)).unwrap();
        assert!(load(dir, transfer).is_err());
        assert!(!payload(dir, transfer).exists());
        assert!(load(dir, checkpoint).is_ok());
        assert!(!dir.join("agent-catalog/receipts").exists());
    }

    #[test]
    fn cancelling_after_staging_never_publishes_and_tampering_blocks_recovery() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let root = sample();
        let remove = batch(vec![root.clone()], vec![], "edit");
        let id = remove.version.unwrap();
        let mut map = [(root.collection.id, root.clone())].into();
        assert!(storage::commit(&dir.join("collections"), &mut map, remove, &|| true).is_err());
        assert!(!payload(dir, id).exists());
        assert!(list(dir).unwrap().is_empty());
        let id = save(dir, &root, None).unwrap();
        atomic_write_json(&payload(dir, id), &Envelope::new(vec![sample()])).unwrap();
        assert!(load(dir, id).is_err());
        let mut changed = root.clone();
        changed.collection.name.push('x');
        atomic_write_json(&payload(dir, id), &Envelope::new(vec![changed])).unwrap();
        assert!(load(dir, id).is_err());
        atomic_write_json(&payload(dir, id), &Envelope::new(vec![root])).unwrap();
        let mut index = Index::read(dir).unwrap();
        index.versions[0].targets.push(Target {
            id: Uuid::new_v4(),
            name: "Unexpected".into(),
            before: None,
            after: Some("absent".into()),
        });
        index.write(dir).unwrap();
        assert!(load(dir, id).is_err());
    }

    #[test]
    fn deletion_revisions_change_on_recreation_and_recovery_can_replay_absence() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let root = sample();
        let id = root.collection.id.0;
        commit(dir, batch(vec![root.clone()], vec![], "edit"));
        let tombstone = tombstones(dir).unwrap()[&id].clone();
        let restore = commit(dir, batch(vec![], vec![root.clone()], "restore"));
        let (entry, absent) = load(dir, restore).unwrap();
        assert!(entry.targets[0].before.is_none() && absent.is_empty());
        assert!(tombstones(dir).unwrap().is_empty());
        commit(dir, batch(vec![root], vec![], "restore"));
        assert_ne!(tombstones(dir).unwrap()[&id], tombstone);
        clear(dir, None).unwrap();
        assert!(tombstones(dir).unwrap().is_empty());
        assert!(list(dir).unwrap().is_empty());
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
        save(dir, &record, None).unwrap();
        let mut index = Index::read(dir).unwrap();
        assert!(index.prune(1, 1).is_empty());
        assert_eq!(index.versions[1].kind, "legacy");
        clear(dir, Some(record.collection.id.0)).unwrap();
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

    #[test]
    fn startup_removes_only_the_interrupted_snapshot_and_private_temp_files() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let collections = dir.join("collections");
        fs::create_dir(&collections).unwrap();
        let change = batch(vec![sample()], vec![], "edit");
        let entry = prepare(dir, &change).unwrap().unwrap();
        let path = payload(dir, entry.id);
        let other = payload(dir, Uuid::new_v4());
        fs::write(&other, "unrelated").unwrap();
        fs::write(path.with_extension("json.tmp"), "partial").unwrap();
        fs::write(collections.join(".catalog-commit.tmp"), "partial").unwrap();
        storage::recover(&collections).unwrap();
        assert!(!path.exists());
        assert!(!path.with_extension("json.tmp").exists());
        assert!(!collections.join(".catalog-commit.tmp").exists());
        assert!(!staged(dir).exists());
        assert!(other.exists());
    }

    #[test]
    fn cleanup_preserves_a_manual_snapshot_committed_before_marker_removal() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let saved = sample();
        let id = save(dir, &saved, None).unwrap();
        atomic_write_json(&staged(dir), &Envelope::new(id)).unwrap();
        storage::recover(&dir.join("collections")).unwrap();
        assert!(!staged(dir).exists());
        assert_eq!(load(dir, id).unwrap().1, vec![saved]);
        let change = batch(vec![sample()], vec![], "edit");
        let orphan = prepare(dir, &change).unwrap().unwrap();
        clear(dir, None).unwrap();
        assert!(!payload(dir, orphan.id).exists());
    }

    #[test]
    fn replay_after_interrupted_publication_keeps_exactly_one_entry() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let mut a = sample();
        let b = sample();
        a.collection.items.push(folder());
        let mut next = vec![a.clone(), b.clone()];
        let item = next[0].collection.items.pop().unwrap();
        next[1].collection.items.push(item);
        let change = batch(vec![a, b], next, "transfer");
        let entry = prepare(dir, &change).unwrap().unwrap();
        assert!(Index::read(dir).unwrap().versions.is_empty());
        let pending = storage::pending(&dir.join("collections"));
        let mut journal = serde_json::to_value(&change).unwrap();
        journal["manifest"] = json!(entry);
        storage::remove(&payload(dir, entry.id)).unwrap();
        for _ in 0..2 {
            atomic_write_json(&pending, &Envelope::new(&journal)).unwrap();
            assert!(list(dir).is_err());
            storage::recover(&dir.join("collections")).unwrap();
            assert_eq!(list(dir).unwrap().len(), 1);
            assert_eq!(load(dir, entry.id).unwrap().1, change.before);
        }
    }
}
