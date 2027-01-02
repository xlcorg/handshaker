//! Desktop transactions and recovery. The [`super::coordinator`] holds the profile
//! lock across reading the live catalog, validating the selection and publishing.
use super::{
    digest, edit, policy,
    storage::{self, Batch, Receipt, Record},
    versions, walk, Code, Outcome,
};
use crate::{
    auth::SavedAuthConfig,
    collections::{Collection, CollectionStore, Item},
    env::{Environment, EnvironmentStore},
    error::CoreError,
    mcp::{load_mcp_config, mcp_config_path, McpConfig},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, CoreError>;
fn invalid(message: &str) -> CoreError {
    CoreError::InvalidTarget(message.into())
}

struct Node<'a> {
    parent: (bool, Uuid),
    position: usize,
    item: &'a Item,
}

fn index(roots: &[Record]) -> BTreeMap<Uuid, Node<'_>> {
    fn visit<'a>(items: &'a [Item], parent: (bool, Uuid), map: &mut BTreeMap<Uuid, Node<'a>>) {
        for (position, item) in items.iter().enumerate() {
            map.insert(
                item.id().0,
                Node {
                    parent,
                    position,
                    item,
                },
            );
            if let Item::Folder(f) = item {
                visit(&f.items, (false, f.id.0), map);
            }
        }
    }
    let mut map = BTreeMap::new();
    for r in roots {
        visit(&r.collection.items, (true, r.collection.id.0), &mut map);
    }
    map
}

pub fn structural(before: &[Record], after: &[Record]) -> bool {
    if before.len() != after.len()
        || before
            .iter()
            .any(|b| !after.iter().any(|a| a.collection.id == b.collection.id))
    {
        return true;
    }
    let left = index(before);
    let right = index(after);
    left.len() != right.len()
        || left.iter().any(|(id, old)| match right.get(id) {
            Some(new) => {
                old.parent != new.parent
                    || std::mem::discriminant(old.item) != std::mem::discriminant(new.item)
            }
            None => true,
        })
}

#[derive(Default, Debug)]
pub struct Difference {
    pub counts: BTreeMap<String, usize>,
    pub changes: Vec<Change>,
}
#[derive(Debug)]
pub struct Change {
    pub kind: &'static str,
    pub name: String,
}

impl Difference {
    fn add(&mut self, kind: &'static str, name: &str) {
        *self.counts.entry(kind.into()).or_default() += 1;
        // A preview remains small even for a generated collection. Counts are exact.
        if self.changes.len() < 100 {
            self.changes.push(Change {
                kind,
                name: name.into(),
            });
        }
    }
}

fn difference(before: &[Record], after: &[Record]) -> Difference {
    let mut diff = Difference::default();
    for old in before.iter().map(|r| &r.collection) {
        let Some(new) = after.iter().map(|r| &r.collection).find(|c| c.id == old.id) else {
            diff.add("roots_removed", &old.name);
            continue;
        };
        if old.auth != new.auth
            || old.default_tls != new.default_tls
            || old.skip_tls_verify != new.skip_tls_verify
            || old.name != new.name
            || old.description != new.description
        {
            diff.add("settings", &new.name);
        }
        let keys: BTreeSet<_> = old.variables.keys().chain(new.variables.keys()).collect();
        for key in keys {
            if old.variables.get(key) != new.variables.get(key) {
                diff.add("variables", key);
            }
        }
        if old.variables == new.variables && old.variables.keys().ne(new.variables.keys()) {
            diff.add("variables", &new.name);
        }
        if old.links != new.links {
            diff.add("links", &new.name);
        }
    }
    for r in after {
        if !before.iter().any(|b| b.collection.id == r.collection.id) {
            diff.add("roots_added", &r.collection.name);
        }
    }
    let left = index(before);
    let right = index(after);
    // Compare relative order only among siblings that stayed under the same
    // parent. Inserting a first child does not move every later sibling.
    let mut siblings = BTreeMap::<_, Vec<_>>::new();
    for (id, old) in &left {
        let Some(new) = right.get(id) else {
            diff.add("removed", old.item.name());
            continue;
        };
        if old.parent != new.parent {
            diff.add("moved", new.item.name());
        } else {
            siblings.entry(old.parent).or_default().push((
                old.position,
                new.position,
                new.item.name(),
            ));
        }
        let changed = match (old.item, new.item) {
            (Item::Request(a), Item::Request(b)) => a.template != b.template,
            (Item::Folder(_), Item::Folder(_)) => false,
            _ => true,
        };
        if changed || old.item.name() != new.item.name() {
            diff.add("changed", new.item.name());
        }
    }
    for group in siblings.values_mut() {
        group.sort_unstable_by_key(|row| row.0);
        let mut positions = group.iter().map(|row| row.1).collect::<Vec<_>>();
        positions.sort_unstable();
        for (row, position) in group.iter().zip(positions) {
            if row.1 != position {
                diff.add("moved", row.2);
            }
        }
    }
    for (id, new) in &right {
        if !left.contains_key(id) {
            diff.add("added", new.item.name());
        }
    }
    diff
}
pub fn counts(before: &[Record], after: &[Record]) -> BTreeMap<String, usize> {
    difference(before, after).counts
}

fn verify_ids(live: &[Record], before: &[Record], next: &[Collection]) -> Result<()> {
    let mut roots = HashSet::new();
    let mut ids = HashMap::new();
    for record in live
        .iter()
        .filter(|r| !before.iter().any(|b| b.collection.id == r.collection.id))
    {
        let c = &record.collection;
        roots.insert(c.id);
        walk(&c.items, &mut |it| {
            ids.insert(it.id(), &c.name);
        });
    }
    for c in next {
        if !roots.insert(c.id) {
            return Err(invalid("This collection ID is already in use."));
        }
        edit::validate_size(&c.items, 0, &mut 50_000)
            .map_err(|_| invalid("The resulting collection is too deep or too large."))?;
        let mut duplicate = None;
        walk(&c.items, &mut |it| {
            if let Some(owner) = ids.insert(it.id(), &c.name) {
                duplicate = Some(owner);
            }
        });
        if let Some(owner) = duplicate {
            return Err(invalid(&format!(
                "An item with this ID already exists in {owner}."
            )));
        }
    }
    Ok(())
}

struct Transaction {
    before: Vec<Record>,
    after: Vec<Record>,
    config: McpConfig,
    outcome: Outcome,
    invalidated: usize,
}

impl Transaction {
    fn prepare(
        mut config: McpConfig,
        live: &[Record],
        before: Vec<Record>,
        next: Vec<Collection>,
    ) -> Result<Self> {
        verify_ids(live, &before, &next)?;
        let after: Vec<_> = next
            .into_iter()
            .map(|c| {
                let old = before.iter().find(|r| r.collection.id == c.id);
                Record::updated(old, c)
            })
            .collect();
        let changed = after
            .iter()
            .filter(|r| !before.contains(r))
            .map(|r| r.collection.id.0)
            .collect();
        let removed = before
            .iter()
            .filter(|b| !after.iter().any(|a| a.collection.id == b.collection.id))
            .map(|r| r.collection.id.0)
            .collect();
        let invalidated = super::reconcile_grants(&mut config, live, &before, &after);
        Ok(Self {
            before,
            after,
            config,
            invalidated,
            outcome: Outcome {
                changed,
                removed,
                committed: false,
                reply: Value::Null,
            },
        })
    }

    fn unchanged(&self) -> bool {
        self.outcome.changed.is_empty() && self.outcome.removed.is_empty()
    }

    fn publish(
        mut self,
        profile: &Path,
        store: &dyn CollectionStore,
        reason: &str,
        checkout: Option<Uuid>,
        environments: &[Environment],
    ) -> Result<Outcome> {
        if self.unchanged() && checkout.is_none() {
            return Ok(self.outcome);
        }
        let version = checkout.or_else(|| {
            (matches!(reason, "restore" | "import" | "delete_entries")
                || structural(&self.before, &self.after))
            .then(Uuid::new_v4)
        });
        let batch = Batch {
            environments: environments.to_vec(),
            before: self.before,
            after: self.after,
            config: self.config,
            operation_id: Uuid::new_v4(),
            receipt: Receipt {
                digest: String::new(),
                reply: Value::Null,
            },
            version,
            reason: reason.into(),
        };
        store.commit_catalog(batch, &|| false).map_err(|err| {
            // A rolled back import removes its journal, so later writes can go on.
            storage::require_ready(&profile.join("collections"))
                .err()
                .unwrap_or_else(|| match err.code {
                    Code::Conflict => CoreError::CatalogConflict,
                    Code::ConfigCorrupt => {
                        CoreError::ConfigCorrupt(mcp_config_path(profile).display().to_string())
                    }
                    _ => CoreError::Persistence(err.message),
                })
        })?;
        self.outcome.committed = true;
        Ok(self.outcome)
    }
}

/// A desktop command supplies the exact roots read under the profile lock.
/// Retain the live generation stamps even when no timeline entry is needed.
pub fn commit(
    profile: &Path,
    store: &dyn CollectionStore,
    before: Vec<Collection>,
    after: Vec<Collection>,
    reason: &str,
) -> Result<Outcome> {
    prepare_desktop(profile, store, before, after)?.publish(profile, store, reason, None, &[])
}

/// A mixed import has one commit point. Hold the environment lock across
/// validation, staging and catalog publication, then swap its mirror infallibly.
pub fn commit_import(
    profile: &Path,
    store: &dyn CollectionStore,
    before: Vec<Collection>,
    after: Vec<Collection>,
    env_store: &dyn EnvironmentStore,
    imported: Vec<Environment>,
) -> Result<(Outcome, u32, u32)> {
    if after.is_empty() {
        let (added, updated) = env_store.merge_import(imported)?;
        return Ok((Outcome::plain(Value::Null), added, updated));
    }
    let transaction = prepare_desktop(profile, store, before, after)?;
    if transaction.unchanged() {
        let (added, updated) = env_store.merge_import(imported)?;
        return Ok((transaction.outcome, added, updated));
    }
    if imported.is_empty() {
        let outcome = transaction.publish(profile, store, "import", None, &[])?;
        return Ok((outcome, 0, 0));
    }
    let pending = env_store.prepare_import(imported)?;
    let outcome = transaction.publish(profile, store, "import", None, &pending.next)?;
    let (added, updated) = pending.publish();
    Ok((outcome, added, updated))
}

fn prepare_desktop(
    profile: &Path,
    store: &dyn CollectionStore,
    before: Vec<Collection>,
    after: Vec<Collection>,
) -> Result<Transaction> {
    // Even an unchanged save must not report success over a pending journal.
    storage::require_ready(&profile.join("collections"))?;
    let live = store.catalog_snapshot();
    let mut seen = HashSet::new();
    let mut base = vec![];
    for c in before {
        let r = live
            .iter()
            .find(|r| r.collection.id == c.id && r.collection == c)
            .ok_or(CoreError::CatalogConflict)?;
        if !seen.insert(c.id) {
            return Err(invalid("Duplicate collection in transaction."));
        }
        base.push(r.clone());
    }
    Transaction::prepare(load_mcp_config(profile)?, &live, base, after)
}

pub struct Preview {
    pub token: String,
    pub targets: Vec<(Uuid, String, bool)>,
    pub diff: Difference,
    pub missing_variables: BTreeSet<String>,
    pub protected_changes: bool,
    pub unchanged: bool,
    pub reset: bool,
    checkout: Option<Uuid>,
}

fn preserve_view(items: &mut [Item], live: &BTreeMap<Uuid, Node<'_>>) {
    for item in items {
        let current = live.get(&item.id().0).map(|node| node.item);
        match item {
            Item::Request(req) => {
                let prior = match current {
                    Some(Item::Request(old)) => Some(old),
                    _ => None,
                };
                req.last_used_at = prior.and_then(|r| r.last_used_at);
                req.use_count = prior.map_or(0, |r| r.use_count);
            }
            Item::Folder(folder) => {
                folder.expanded = matches!(current, Some(Item::Folder(f)) if f.expanded);
                preserve_view(&mut folder.items, live);
            }
        }
    }
}

fn protected(r: &Record, config: &McpConfig) -> bool {
    let c = &r.collection;
    if c.auth != SavedAuthConfig::None
        || c.skip_tls_verify
        || !policy::protected_vars(c, &policy::CatalogPolicy::new(config, &[])).is_empty()
    {
        return true;
    }
    let mut sensitive = false;
    walk(&c.items, &mut |it| {
        if let Item::Request(req) = it {
            sensitive |= policy::has_auth(&req.template)
                || !policy::visible(req, &config.extra_redacted_headers);
        }
    });
    sensitive
}

fn recovery(
    profile: &Path,
    store: &dyn CollectionStore,
    version_id: Uuid,
    env_keys: &BTreeSet<String>,
) -> Result<(Preview, Transaction)> {
    storage::require_ready(&profile.join("collections"))?;
    let current_id = versions::current_id(profile)?;
    let reset = Some(version_id) == current_id;
    let (version, mut saved) = if reset {
        versions::load_snapshot(profile, version_id)?
    } else {
        versions::load(profile, version_id)?
    };
    let mut live = store.catalog_snapshot();
    live.sort_by_key(|r| r.collection.id.0);
    saved.sort_by_key(|r| r.collection.id.0);
    // A legacy or temporary recovery copy only knows the roots it covered.
    // Missing unrelated collections never imply deletion for these copies.
    let backup = matches!(version.kind.as_str(), "legacy" | "agent");
    let mut ids = BTreeSet::new();
    if backup {
        ids.extend(version.targets.iter().map(|t| t.id));
        if ids.is_empty()
            || ids.len() != version.targets.len()
            || saved.iter().any(|r| !ids.contains(&r.collection.id.0))
        {
            return Err(invalid("The backup has an invalid target list."));
        }
    } else {
        ids.extend(live.iter().chain(&saved).map(|r| r.collection.id.0));
    }
    let old: BTreeMap<_, _> = live.iter().map(|r| (r.collection.id.0, r)).collect();
    let tombstones = versions::tombstones(profile)?;
    let mut revisions = BTreeMap::new();
    for key in &ids {
        let revision = match old.get(key) {
            Some(record) => Some(record.revision()),
            None => {
                let proof = tombstones.get(key).cloned();
                if backup && proof.is_none() {
                    return Err(invalid("The collection is missing without a verified deletion. Restore is unavailable."));
                }
                proof
            }
        };
        revisions.insert(*key, revision);
    }
    let before: Vec<_> = live
        .iter()
        .filter(|r| ids.contains(&r.collection.id.0))
        .cloned()
        .collect();
    let existing = index(&before);
    let next = saved
        .iter()
        .map(|record| {
            let mut c = record.collection.clone();
            let same = old.get(&c.id.0);
            c.pinned = same.is_some_and(|r| r.collection.pinned);
            c.expanded = same.is_some_and(|r| r.collection.expanded);
            preserve_view(&mut c.items, &existing);
            c
        })
        .collect();
    let config = load_mcp_config(profile)?;
    let tx = Transaction::prepare(config.clone(), &live, before, next)?;
    let touched: HashSet<_> = tx
        .outcome
        .changed
        .iter()
        .chain(&tx.outcome.removed)
        .copied()
        .collect();
    let targets = old
        .iter()
        .filter(|(id, _)| touched.contains(*id))
        .map(|(id, record)| (*id, record.collection.name.clone(), false))
        .chain(
            saved
                .iter()
                .filter(|r| !old.contains_key(&r.collection.id.0))
                .map(|r| (r.collection.id.0, r.collection.name.clone(), true)),
        )
        .collect();
    let mut diff = difference(&tx.before, &tx.after);
    if tx.invalidated > 0 {
        diff.counts.insert("grants".into(), tx.invalidated);
    }
    let mut missing_variables = BTreeSet::new();
    for record in tx
        .after
        .iter()
        .filter(|r| touched.contains(&r.collection.id.0))
    {
        let c = &record.collection;
        let mut inspect = |text: &str| {
            for name in policy::refs(text) {
                if !c.variables.contains_key(name) && !env_keys.contains(name) {
                    missing_variables.insert(name.to_owned());
                }
            }
        };
        walk(&c.items, &mut |item| {
            if let Item::Request(req) = item {
                inspect(&serde_json::json!(req.template).to_string());
            }
        });
        for value in c.variables.values() {
            inspect(value);
        }
        for link in &c.links {
            inspect(&link.url);
        }
    }
    let protected_changes = tx
        .before
        .iter()
        .chain(&tx.after)
        .any(|r| touched.contains(&r.collection.id.0) && protected(r, &tx.config));
    // Bind confirmation to the user's selection, payload, current targets and
    // authorization state. Fresh generation stamps are created again on commit.
    let token = digest(&(
        version_id,
        current_id,
        backup,
        &saved,
        &revisions,
        &config,
        &missing_variables,
    ));
    let preview = Preview {
        token,
        targets,
        diff,
        missing_variables,
        protected_changes,
        unchanged: tx.unchanged(),
        reset,
        checkout: (!backup).then_some(version_id),
    };
    Ok((preview, tx))
}

pub fn preview(
    profile: &Path,
    store: &dyn CollectionStore,
    version_id: Uuid,
    env_keys: &BTreeSet<String>,
) -> Result<Preview> {
    recovery(profile, store, version_id, env_keys).map(|(preview, _)| preview)
}

pub fn restore(
    profile: &Path,
    store: &dyn CollectionStore,
    version_id: Uuid,
    env_keys: &BTreeSet<String>,
    token: &str,
) -> Result<Outcome> {
    let (preview, transaction) = recovery(profile, store, version_id, env_keys)?;
    if preview.token != token {
        return Err(invalid(
            "The collection or permissions changed. Review the restore again.",
        ));
    }
    match preview.checkout {
        Some(id) if !preview.reset || !preview.unchanged => {
            transaction.publish(profile, store, "checkout", Some(id), &[])
        }
        _ => transaction.publish(profile, store, "restore", None, &[]),
    }
}
