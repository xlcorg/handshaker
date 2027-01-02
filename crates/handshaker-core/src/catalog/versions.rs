//! Private, profile-scoped checkpoints. Callers hold the same lock as catalog writes.
//! The index determines which payloads are committed. A staged file is never sufficient.
use super::{
    digest, history, schema,
    storage::{self, Batch, Record},
    timestamp,
};
use crate::{
    error::CoreError,
    persist::{atomic_write_json, read_json, stage_json, Envelope, StagedFile},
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
const CATALOG_LIMIT: usize = 50;
const PROFILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Version {
    pub id: Uuid,
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    #[serde(skip)]
    pub current: bool,
    #[serde(skip)]
    pub working_changes: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    working: Option<Snapshot>,
    pub operation_id: Uuid,
    pub created_at_ms: u64,
    pub actor: String,
    pub reason: String,
    pub label: Option<String>,
    pub kind: String,
    pub bytes: u64,
    pub targets: Vec<Target>,
    pub counts: BTreeMap<String, usize>,
    // Required to verify checksums of older, partial backups only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    deleted: Vec<Deleted>,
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
struct Deleted {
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
    #[serde(default)]
    head: Option<Uuid>,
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

type Snapshot = BTreeMap<Uuid, Object>;

/// Many catalog states can share the same immutable collection file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Object {
    id: Uuid,
    checksum: String,
    bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Staged {
    Single(Uuid), // pre-catalog checkpoints
    Catalog(Vec<Uuid>),
}

fn staged_ids(profile: &Path) -> Result<Vec<Uuid>> {
    let path = staged(profile);
    if !path.try_exists().map_err(|_| invalid())? {
        return Ok(vec![]);
    }
    Ok(match read_json(&path).map_err(|_| invalid())? {
        Staged::Single(id) => vec![id],
        Staged::Catalog(ids) => ids,
    })
}

// A profile has one writer. Never infer ownership by scanning the directory,
// since older releases keep private backups alongside these objects.
pub(super) fn clean_staged(profile: &Path) -> Result<()> {
    let ids = staged_ids(profile)?;
    if ids.is_empty() {
        return Ok(());
    }
    storage::require_ready(&profile.join("collections"))?;
    let index: Index = crate::persist::read_json_or_default(&index_path(profile))?;
    let files = index.files();
    for id in ids {
        let path = payload(profile, id);
        if !files.contains(&id) && path.try_exists().map_err(|_| invalid())? {
            read_json::<Vec<Record>>(&path).map_err(|_| invalid())?;
            storage::remove(&path)?;
        }
        storage::remove(&path.with_extension("json.tmp"))?;
    }
    storage::remove(&staged(profile))
}

impl Version {
    /// Compare against the manifest without opening every payload to list the timeline.
    pub fn has_working_changes(&self, live: &[Record]) -> bool {
        if !self.current {
            return self.working_changes;
        }
        self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.len() != live.len()
                || live.iter().any(|r| {
                    snapshot
                        .get(&r.collection.id.0)
                        .is_none_or(|object| object.checksum != digest(&normalized(r)))
                })
        })
    }

    fn objects(&self) -> impl Iterator<Item = &Object> {
        self.snapshot
            .iter()
            .chain(&self.working)
            .flat_map(|s| s.values())
    }

    fn digest(&self) -> String {
        digest(&(
            self.id,
            self.operation_id,
            self.parent_id,
            &self.kind,
            &self.snapshot,
            &self.working,
            &self.targets,
            &self.deleted,
        ))
    }

    fn seal(&mut self) {
        self.checksum = self.digest();
    }

    fn display(mut self, head: Option<Uuid>) -> Self {
        self.current = head == Some(self.id);
        self.working_changes = self.working.is_some();
        if self.snapshot.is_none() {
            self.kind = "legacy".into();
        }
        self
    }

    fn state(&self, saved: bool) -> Result<&Snapshot> {
        let base = self.snapshot.as_ref().ok_or_else(invalid)?;
        Ok(if saved {
            base
        } else {
            self.working.as_ref().unwrap_or(base)
        })
    }

    fn verify_partial(&self, roots: &[Record]) -> Result<()> {
        let checksum = if self.kind == "legacy" {
            digest(&roots)
        } else {
            digest(&(
                self.id,
                self.operation_id,
                &self.targets,
                &self.deleted,
                roots,
            ))
        };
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
            || self.checksum != checksum
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl Index {
    fn files(&self) -> HashSet<Uuid> {
        self.versions
            .iter()
            .filter(|v| v.snapshot.is_none())
            .map(|v| v.id)
            .chain(self.versions.iter().flat_map(|v| v.objects().map(|o| o.id)))
            .collect()
    }

    fn validate(&self) -> Result<()> {
        let mut ids = HashSet::new();
        for v in &self.versions {
            if !ids.insert(v.id) || (v.snapshot.is_some() && v.checksum != v.digest()) {
                return Err(invalid());
            }
        }
        if let Some(head) = self.head {
            if !self
                .versions
                .iter()
                .any(|v| v.id == head && v.snapshot.is_some() && v.kind != "agent")
            {
                return Err(invalid());
            }
        }
        let files = self.files();
        if self.retired.iter().any(|id| files.contains(id)) {
            return Err(invalid());
        }
        Ok(())
    }

    fn read(profile: &Path) -> Result<Self> {
        let path = index_path(profile);
        if path.try_exists().map_err(|_| invalid())? {
            let mut index: Self = read_json(&path).map_err(|_| invalid())?;
            index.validate()?;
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

    fn prune(&mut self, max_count: usize, max_bytes: u64) {
        // The parent may be the only copy of a just-deleted collection.
        // Keep it recoverable even if it alone exceeds the byte target.
        let parent = self
            .versions
            .iter()
            .find(|v| Some(v.id) == self.head)
            .and_then(|v| v.parent_id);
        let mut keep = HashSet::new();
        let mut files = HashSet::new();
        let mut bytes = 0u64;
        let mut count = 0;
        let mut candidates: Vec<_> = self
            .versions
            .iter()
            .filter(|v| v.snapshot.is_some())
            .collect();
        candidates.sort_by_key(|v| (Some(v.id) != self.head, Some(v.id) != parent));
        for v in candidates {
            let required = Some(v.id) == self.head
                || Some(v.id) == parent
                || (v.kind == "agent"
                    && self
                        .versions
                        .first()
                        .is_some_and(|latest| latest.id == v.id));
            let mut extra = BTreeMap::new();
            for object in v.objects().filter(|o| !files.contains(&o.id)) {
                extra.insert(object.id, object.bytes);
            }
            let size = extra.values().fold(bytes, |sum, n| sum.saturating_add(*n));
            if !required && (size > max_bytes || (count >= max_count && v.kind != "agent")) {
                continue;
            }
            files.extend(extra.into_keys());
            bytes = size;
            keep.insert(v.id);
            if v.kind != "agent" {
                count += 1;
            }
        }
        self.versions
            .retain(|v| v.snapshot.is_none() || keep.contains(&v.id));
        for v in &mut self.versions {
            if v.parent_id.is_some_and(|id| !keep.contains(&id)) {
                v.parent_id = None;
                v.seal();
            }
        }
    }

    fn collect_retired(&mut self, profile: &Path) {
        self.retired
            .retain(|id| storage::remove(&payload(profile, *id)).is_err());
    }

    fn commit(&self, profile: &Path) -> Result<()> {
        self.stage(profile)?.publish()?;
        self.finish_commit(profile);
        Ok(())
    }

    pub(super) fn stage(&self, profile: &Path) -> Result<StagedFile> {
        self.validate()?;
        stage_json(&index_path(profile), &Envelope::new(self))
    }

    pub(super) fn finish_commit(&self, profile: &Path) {
        let _ = storage::remove(&staged(profile));
        // Retired IDs stay in the durable index until the next successful
        // write, so startup can finish cleanup after a crash.
        for id in &self.retired {
            let _ = storage::remove(&payload(profile, *id));
        }
    }

    fn tombstones(&mut self, batch: &Batch) {
        for r in &batch.after {
            self.tombstones.remove(&r.collection.id.0);
        }
        for r in &batch.before {
            let id = r.collection.id;
            if !batch.after.iter().any(|a| a.collection.id == id) {
                let revision = batch.receipt.reply["revision"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| batch.operation_id.to_string());
                self.tombstones.insert(id.0, revision);
            }
        }
        let tracked = self
            .versions
            .iter()
            .flat_map(|v| v.targets.iter().map(|t| t.id))
            .collect::<HashSet<_>>();
        self.tombstones.retain(|id, _| tracked.contains(id));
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

pub(super) fn is_agent(reason: &str) -> bool {
    schema::TOOLS.contains(&reason)
}
// UI state, counters and execution generations never participate in a
// snapshot. Re-entering a version can regenerate grants' keys independently.
fn normalized(record: &Record) -> Record {
    let mut c = storage::authored(&record.collection);
    c.pinned = false;
    Record::legacy(c)
}

fn load_object(profile: &Path, id: Uuid, object: &Object) -> Result<Record> {
    let mut records: Vec<Record> =
        read_json(&payload(profile, object.id)).map_err(|_| invalid())?;
    let record = records.pop().ok_or_else(invalid)?;
    if !records.is_empty() || record.collection.id.0 != id || digest(&record) != object.checksum {
        return Err(invalid());
    }
    Ok(record)
}

/// A proposed transaction is built entirely in memory. Only new collection
/// payloads need staging, and no catalog metadata is visible until publish.
struct Plan {
    index: Index,
    previous: HashSet<Uuid>,
    known: BTreeMap<String, Object>,
    pending: Vec<(Uuid, Vec<u8>)>,
}

impl Plan {
    fn new(profile: &Path) -> Result<Self> {
        let index = current(profile)?;
        let previous = index.files();
        let known = index
            .versions
            .iter()
            .flat_map(Version::objects)
            .map(|o| (o.checksum.clone(), o.clone()))
            .collect();
        Ok(Self {
            index,
            previous,
            known,
            pending: vec![],
        })
    }

    fn capture<'a>(
        &mut self,
        profile: &Path,
        records: impl IntoIterator<Item = &'a Record>,
        verify: bool,
    ) -> Result<Snapshot> {
        let mut state = Snapshot::new();
        for r in records {
            let record = normalized(r);
            let checksum = digest(&record);
            let object = match self.known.get(&checksum) {
                Some(object) => {
                    // A known digest alone does not prove a reusable backup
                    // survived. Check affected payloads before overwriting live data.
                    if verify && self.previous.contains(&object.id) {
                        load_object(profile, r.collection.id.0, object)?;
                    }
                    object.clone()
                }
                None => {
                    let id = Uuid::new_v4();
                    let data = crate::persist::to_json_bytes(
                        &payload(profile, id),
                        &Envelope::new([record]),
                    )?;
                    let object = Object {
                        id,
                        bytes: data.len() as u64,
                        checksum: checksum.clone(),
                    };
                    self.pending.push((id, data));
                    self.known.insert(checksum, object.clone());
                    object
                }
            };
            if state.insert(r.collection.id.0, object).is_some() {
                return Err(invalid());
            }
        }
        Ok(state)
    }

    fn add(&mut self, mut v: Version) {
        v.seal();
        if v.kind != "agent" {
            self.index.head = Some(v.id);
        }
        self.index.versions.insert(0, v);
    }

    // Only the unsaved work on a version follows its pointer. Its original
    // snapshot and every existing descendant remain immutable.
    fn leave(&mut self, live: &Snapshot) -> Result<()> {
        if let Some(head) = self.index.head {
            let parent = self
                .index
                .versions
                .iter_mut()
                .find(|v| v.id == head)
                .ok_or_else(invalid)?;
            parent.working = (parent.snapshot.as_ref() != Some(live)).then(|| live.clone());
            parent.seal();
        }
        Ok(())
    }

    fn checkout(&mut self, id: Uuid, live: &Snapshot, after: &Snapshot) -> Result<()> {
        let reset = self.index.head == Some(id);
        if !reset {
            self.leave(live)?;
        }
        let destination = self
            .index
            .versions
            .iter_mut()
            .find(|v| v.id == id)
            .ok_or_else(invalid)?;
        if destination.kind == "agent" || destination.state(reset)? != after {
            return Err(invalid());
        }
        destination.working = None;
        destination.seal();
        self.index.head = Some(id);
        Ok(())
    }

    fn stage(mut self, profile: &Path) -> Result<Index> {
        self.index.prune(CATALOG_LIMIT, PROFILE_BYTES);
        let files = self.index.files();
        self.index
            .retired
            .extend(self.previous.difference(&files).copied());
        self.index.validate()?;
        self.pending.retain(|(id, _)| files.contains(id));
        storage::private(&profile.join("agent-catalog"))?;
        if !self.pending.is_empty() {
            storage::private(&profile.join("agent-catalog/versions"))?;
            let mut ids = vec![];
            for (id, _) in &self.pending {
                let path = payload(profile, *id);
                if path.try_exists().map_err(|_| invalid())?
                    || path
                        .with_extension("json.tmp")
                        .try_exists()
                        .map_err(|_| invalid())?
                {
                    return Err(invalid());
                }
                ids.push(*id);
            }
            atomic_write_json(&staged(profile), &Envelope::new(ids))?;
            for (id, bytes) in self.pending {
                crate::persist::atomic_write_bytes(&payload(profile, id), &bytes)?;
            }
        }
        Ok(self.index)
    }
}

fn entry(
    id: Uuid,
    operation_id: Uuid,
    parent_id: Option<Uuid>,
    kind: &str,
    reason: &str,
    state: Snapshot,
) -> Version {
    Version {
        id,
        operation_id,
        parent_id,
        created_at_ms: timestamp(),
        current: false,
        working_changes: false,
        actor: if is_agent(reason) { "agent" } else { "user" }.into(),
        reason: reason.into(),
        label: None,
        kind: kind.into(),
        bytes: state.values().map(|o| o.bytes).sum(),
        targets: vec![],
        counts: Default::default(),
        deleted: vec![],
        snapshot: Some(state),
        working: None,
        checksum: String::new(),
    }
}

pub(super) fn prepare(
    profile: &Path,
    batch: &Batch,
    map: &std::collections::HashMap<crate::collections::CollectionId, Record>,
) -> Result<Option<Index>> {
    let Some(id) = batch.version else {
        return Ok(None);
    };
    let mut plan = Plan::new(profile)?;
    let agent_only =
        batch.reason == "edit_collection" && !history::structural(&batch.before, &batch.after);
    let affected = plan.capture(profile, &batch.before, true)?;
    let mut after = if !agent_only || plan.index.head.is_none() {
        plan.capture(
            profile,
            map.values()
                .filter(|r| !affected.contains_key(&r.collection.id.0)),
            false,
        )?
    } else {
        Snapshot::new()
    };
    let mut live = after.clone();
    live.extend(affected.clone());
    if !agent_only {
        after.extend(plan.capture(profile, &batch.after, true)?);
    }

    if batch.reason == "checkout" {
        plan.checkout(id, &live, &after)?;
    } else {
        let op = batch.operation_id;
        if plan.index.head.is_none() {
            let baseline = if agent_only {
                None
            } else {
                batch.receipt.reply["previous_version_id"]
                    .as_str()
                    .and_then(|v| v.parse().ok())
            }
            .unwrap_or_else(Uuid::new_v4);
            plan.add(entry(
                baseline,
                op,
                None,
                "baseline",
                "baseline",
                live.clone(),
            ));
        }
        if is_agent(&batch.reason) {
            // Each affected root has at most one safety copy. A structural
            // operation on it supersedes its old slot too.
            plan.index.versions.retain(|v| {
                v.snapshot.is_none()
                    || v.kind != "agent"
                    || !batch
                        .before
                        .iter()
                        .any(|r| v.targets.iter().any(|t| t.id == r.collection.id.0))
            });
        }
        let (kind, state) = if agent_only {
            ("agent", affected)
        } else {
            plan.leave(&live)?;
            ("automatic", after)
        };
        let mut version = entry(id, op, plan.index.head, kind, &batch.reason, state);
        version.targets = targets(&batch.before, &batch.after);
        version.counts = history::counts(&batch.before, &batch.after);
        plan.add(version);
    }
    plan.index.tombstones(batch);
    plan.stage(profile).map(Some)
}

// Publication of a pre-catalog journal must retain its partial recovery entry.
pub(super) fn publish(
    profile: &Path,
    batch: &Batch,
    partial: Option<&Version>,
    next: Option<&Index>,
) -> Result<()> {
    if let Some(index) = next {
        return index.commit(profile);
    }
    if let Some(v) = partial {
        let mut index = Index::read(profile)?;
        if !index.versions.iter().any(|entry| entry.id == v.id) {
            index.versions.insert(0, v.clone());
        }
        index.tombstones(batch);
        index.commit(profile)?;
    }
    Ok(())
}

pub(super) fn recover_payload(
    profile: &Path,
    batch: &Batch,
    partial: Option<&Version>,
    next: Option<&Index>,
) -> Result<()> {
    if let Some(v) = partial {
        if batch.version != Some(v.id) || v.operation_id != batch.operation_id {
            return Err(invalid());
        }
        v.verify_partial(&batch.before)?;
        atomic_write_json(&payload(profile, v.id), &Envelope::new(&batch.before))?;
    }
    let Some(index) = next else {
        return Ok(());
    };
    index.validate()?;
    // The redo journal carries both sides of each affected collection.
    // Unaffected roots are still available in their live files.
    for object_id in staged_ids(profile)? {
        let (root_id, object) = index
            .versions
            .iter()
            .flat_map(|v| v.snapshot.iter().chain(&v.working))
            .flatten()
            .find(|(_, o)| o.id == object_id)
            .ok_or_else(invalid)?;
        if load_object(profile, *root_id, object).is_ok() {
            continue;
        }
        let from_batch = batch
            .before
            .iter()
            .chain(&batch.after)
            .filter(|r| r.collection.id.0 == *root_id)
            .map(normalized)
            .find(|r| digest(r) == object.checksum);
        let record = match from_batch {
            Some(r) => r,
            None => normalized(&read_json(
                &profile.join(format!("collections/{root_id}.json")),
            )?),
        };
        if digest(&record) != object.checksum {
            return Err(invalid());
        }
        atomic_write_json(&payload(profile, object_id), &Envelope::new([record]))?;
    }
    Ok(())
}

fn current(profile: &Path) -> Result<Index> {
    storage::require_ready(&profile.join("collections"))?;
    clean_staged(profile)?;
    Index::read(profile)
}

pub fn initialized(profile: &Path) -> Result<bool> {
    Ok(index_path(profile).try_exists().map_err(|_| invalid())?
        || profile
            .join("agent-catalog/versions")
            .try_exists()
            .map_err(|_| invalid())?)
}

pub fn current_id(profile: &Path) -> Result<Option<Uuid>> {
    Ok(current(profile)?.head)
}

pub fn list(profile: &Path) -> Result<Vec<Version>> {
    let index = current(profile)?;
    Ok(index
        .versions
        .into_iter()
        .map(|v| v.display(index.head))
        .collect())
}

pub fn tombstones(profile: &Path) -> Result<BTreeMap<Uuid, String>> {
    Ok(current(profile)?.tombstones)
}

fn load_state(profile: &Path, id: Uuid, saved: bool) -> Result<(Version, Vec<Record>)> {
    let index = current(profile)?;
    let v = index
        .versions
        .into_iter()
        .find(|v| v.id == id)
        .ok_or_else(invalid)?;
    if v.kind == "legacy" {
        return legacy(profile, id);
    }
    let roots = if v.snapshot.is_some() {
        v.state(saved)?
            .iter()
            .map(|(key, obj)| load_object(profile, *key, obj))
            .collect::<Result<Vec<_>>>()?
    } else {
        let records: Vec<Record> = read_json(&payload(profile, id)).map_err(|_| invalid())?;
        v.verify_partial(&records)?;
        records
    };
    Ok((v.display(index.head), roots))
}

pub fn load(profile: &Path, id: Uuid) -> Result<(Version, Vec<Record>)> {
    load_state(profile, id, false)
}
pub fn load_snapshot(profile: &Path, id: Uuid) -> Result<(Version, Vec<Record>)> {
    load_state(profile, id, true)
}

pub fn save(profile: &Path, live: &[Record], label: Option<String>) -> Result<Uuid> {
    let mut plan = Plan::new(profile)?;
    let state = plan.capture(profile, live, true)?;
    plan.leave(&state)?;
    let id = Uuid::new_v4();
    let mut version = entry(
        id,
        Uuid::new_v4(),
        plan.index.head,
        "manual",
        "manual",
        state,
    );
    version.label = label.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    version.targets = targets(live, live);
    plan.add(version);
    if let Err(e) = plan.stage(profile).and_then(|index| index.commit(profile)) {
        let _ = clean_staged(profile);
        return Err(e);
    }
    Ok(id)
}

/// Calls `committed` once if this removed any versions. Cleanup can still fail after that.
pub fn clear(profile: &Path, committed: impl FnOnce()) -> Result<()> {
    let mut index = current(profile)?;
    let had_versions = !index.versions.is_empty();
    let files = index.files();
    index.retired.extend(files);
    index.versions.clear();
    index.tombstones.clear();
    index.head = None;
    storage::private(&profile.join("agent-catalog"))?;
    index.commit(profile)?;
    if had_versions {
        committed();
    }
    index.collect_retired(profile);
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
        parent_id: None,
        current: false,
        working_changes: false,
        snapshot: None,
        working: None,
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
    version.verify_partial(&old.roots)?;
    Ok((version, old.roots))
}

#[cfg(test)]
mod tests;
