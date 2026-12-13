//! Desktop transactions and recovery. The caller holds the profile lock across
//! reading the live catalog, validating the selection and publishing the result.
use super::{
    digest, edit, policy,
    storage::{self, Batch, Receipt, Record},
    versions, walk, Outcome,
};
use crate::{
    auth::SavedAuthConfig,
    collections::{tree, Collection, CollectionStore, Item, ItemId},
    error::CoreError,
    mcp::{load_mcp_config, McpConfig},
};
use serde::Serialize;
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
                reply: Value::Null,
            },
        })
    }

    fn unchanged(&self) -> bool {
        self.outcome.changed.is_empty() && self.outcome.removed.is_empty()
    }

    fn publish(self, store: &dyn CollectionStore, reason: &str) -> Result<Outcome> {
        if self.unchanged() {
            return Ok(self.outcome);
        }
        let save = reason == "restore"
            || (!self.before.is_empty()
                && (matches!(reason, "import" | "delete_entries")
                    || structural(&self.before, &self.after)));
        let batch = Batch {
            before: self.before,
            after: self.after,
            config: self.config,
            operation_id: Uuid::new_v4(),
            receipt: Receipt {
                digest: String::new(),
                reply: Value::Null,
            },
            version: save.then(Uuid::new_v4),
            reason: reason.into(),
        };
        store
            .commit_catalog(batch, &|| false)
            .map_err(|err| CoreError::Persistence(err.message))?;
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
    let live = store.catalog_snapshot();
    let mut seen = HashSet::new();
    let mut base = vec![];
    for c in before {
        let r = live
            .iter()
            .find(|r| r.collection.id == c.id && r.collection == c)
            .ok_or_else(|| invalid("The collection changed. Review your edits."))?;
        if !seen.insert(c.id) {
            return Err(invalid("Duplicate collection in transaction."));
        }
        base.push(r.clone());
    }
    Transaction::prepare(load_mcp_config(profile)?, &live, base, after)?.publish(store, reason)
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Selection {
    pub version_id: Uuid,
    pub item_id: Option<Uuid>,
    pub parent_id: Option<Uuid>,
}

pub struct Preview {
    pub token: String,
    pub targets: Vec<(Uuid, String, bool)>,
    pub diff: Difference,
    pub missing_variables: BTreeSet<String>,
    pub protected_changes: bool,
    pub unchanged: bool,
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
        || !policy::protected_vars(c, config).is_empty()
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
    selection: Selection,
    env_keys: &BTreeSet<String>,
) -> Result<(Preview, Transaction)> {
    storage::require_ready(&profile.join("collections"))?;
    let (version, saved) = versions::load(profile, selection.version_id)?;
    let live = store.catalog_snapshot();
    let tombstones = versions::tombstones(profile)?;
    let mut targets = Vec::new();
    let mut revisions = BTreeMap::new();
    let mut before = Vec::new();
    let mut next = Vec::new();
    let deletion = selection
        .item_id
        .map(|id| {
            version
                .deleted
                .iter()
                .find(|d| d.id == id)
                .ok_or_else(|| invalid("This item was not deleted in that operation."))
        })
        .transpose()?;
    if deletion.is_none() && selection.parent_id.is_some() {
        return Err(invalid("Choose an item before selecting its parent."));
    }
    for target in &version.targets {
        if deletion.is_some_and(|d| d.collection_id != target.id) {
            continue;
        }
        let current = live.iter().find(|r| r.collection.id.0 == target.id);
        let original = saved.iter().find(|r| r.collection.id.0 == target.id);
        if original.is_some() != target.before.is_some() || revisions.contains_key(&target.id) {
            return Err(invalid("The version has an invalid target list."));
        }
        let revision = match current {
            Some(r) => {
                before.push(r.clone());
                r.revision()
            }
            None => tombstones.get(&target.id).cloned().ok_or_else(||
                invalid("The collection is missing without a verified deletion. Restore is unavailable."))?,
        };
        revisions.insert(target.id, revision);
        let name = current.map_or(&target.name, |r| &r.collection.name);
        targets.push((target.id, name.clone(), current.is_none()));
        if let Some(d) = deletion {
            let item = original
                .and_then(|r| tree::find_item(&r.collection.items, ItemId(d.id)))
                .ok_or_else(|| invalid("The saved item is missing."))?;
            let mut c = current
                .ok_or_else(|| invalid("Restore the collection first."))?
                .collection
                .clone();
            tree::restore_item(
                &mut c.items,
                item.clone(),
                selection.parent_id.map(ItemId),
                d.position,
            )?;
            next.push(c);
        } else if let Some(old) = original {
            let mut c = old.collection.clone();
            c.pinned = current.is_some_and(|r| r.collection.pinned);
            c.expanded = current.is_some_and(|r| r.collection.expanded);
            next.push(c);
        }
    }
    if targets.is_empty() {
        return Err(invalid("No collection can be restored."));
    }
    let existing = index(&before);
    for c in &mut next {
        preserve_view(&mut c.items, &existing);
    }
    let config = load_mcp_config(profile)?;
    let tx = Transaction::prepare(config.clone(), &live, before, next)?;
    let mut diff = difference(&tx.before, &tx.after);
    if tx.invalidated > 0 {
        diff.counts.insert("grants".into(), tx.invalidated);
    }
    let mut missing_variables = BTreeSet::new();
    for record in &tx.after {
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
        .any(|r| protected(r, &tx.config));
    // Bind confirmation to the user's selection, payload, current targets and
    // authorization state. Fresh generation stamps are created again on commit.
    let token = digest(&(selection, &saved, &revisions, &config, &missing_variables));
    let preview = Preview {
        token,
        targets,
        diff,
        missing_variables,
        protected_changes,
        unchanged: tx.unchanged(),
    };
    Ok((preview, tx))
}

pub fn preview(
    profile: &Path,
    store: &dyn CollectionStore,
    selection: Selection,
    env_keys: &BTreeSet<String>,
) -> Result<Preview> {
    recovery(profile, store, selection, env_keys).map(|(preview, _)| preview)
}

pub fn restore(
    profile: &Path,
    store: &dyn CollectionStore,
    selection: Selection,
    env_keys: &BTreeSet<String>,
    token: &str,
) -> Result<Outcome> {
    let (preview, transaction) = recovery(profile, store, selection, env_keys)?;
    if preview.token != token {
        return Err(invalid(
            "The collection or permissions changed. Review the restore again.",
        ));
    }
    transaction.publish(store, "restore")
}
