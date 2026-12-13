//! Profile-local catalog management. No network, reflection or secret resolution.
mod edit;
mod policy;
mod read;
pub mod schema;
pub mod storage;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use uuid::Uuid;

use crate::{
    agent_wire::{WireError, WireErrorCode as Code},
    collections::{Collection, CollectionStore, Item},
    mcp::McpConfig,
};
use storage::{Receipt, Record};

type Result<T> = std::result::Result<T, WireError>;
pub const RIGHTS: [&str; 6] = [
    "outline", "details", "organize", "edit", "transfer", "delete",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Access {
    pub create: bool,
    pub new_roots: BTreeSet<String>,
    pub roots: BTreeMap<Uuid, BTreeSet<String>>,
    /// A legacy variable stays private until a user explicitly shares it.
    pub shared: BTreeMap<Uuid, BTreeSet<String>>,
}

impl Access {
    pub fn capabilities(&self, id: Uuid) -> Vec<&'static str> {
        let Some(rights) = self.roots.get(&id) else {
            return vec![];
        };
        if !rights.contains("outline") {
            return vec![];
        }
        RIGHTS
            .into_iter()
            .filter(|r| {
                rights.contains(*r)
                    && match *r {
                        "edit" => rights.contains("details"),
                        "transfer" => rights.contains("details") && rights.contains("edit"),
                        _ => true,
                    }
            })
            .collect()
    }
    fn require(&self, id: Uuid, right: &str) -> Result<()> {
        if self.capabilities(id).contains(&right) {
            Ok(())
        } else {
            Err(denied())
        }
    }
    fn share(&mut self, id: Uuid, key: &str) {
        self.shared.entry(id).or_default().insert(key.into());
    }
}

fn digest<T: Serialize>(v: &T) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).expect("serializable catalog data"))
    )
}
fn invalid(path: &str) -> WireError {
    let mut err = WireError::new(
        Code::InvalidArgument,
        "Check the catalog arguments and referenced nodes.",
    );
    err.reason = Some("invalid_argument".into());
    err.field_path = Some(path.into());
    err
}
fn denied() -> WireError {
    WireError::new(
        Code::NotAllowed,
        "This operation is not allowed. Ask the user to review catalog permissions.",
    )
}
fn missing() -> WireError {
    WireError::new(Code::NotFound, "The selected catalog item does not exist.")
}
fn conflict(reason: &str, path: &str) -> WireError {
    let mut err = WireError::new(
        Code::Conflict,
        match reason {
            "stale_cursor" => "The page cursor has expired.",
            "operation_id_reused" => "This operation ID was already used for a different change.",
            _ => "The collection changed after you read it.",
        },
    );
    err.reason = Some(reason.into());
    err.field_path = Some(path.into());
    err.next_action = Some(
        match reason {
            "stale_cursor" => "Restart this read without a cursor.",
            "operation_id_reused" => "Check the original operation and reconcile its outcome.",
            _ => "Read get_collection again and replan the change.",
        }
        .into(),
    );
    err
}
fn storage_error() -> WireError {
    WireError::new(
        Code::Storage,
        "Catalog storage unavailable. Reconcile the profile before trying another change.",
    )
}
fn id(v: &Value) -> Result<Uuid> {
    v.as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| invalid("/collection_id"))
}
fn string<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn walk<'a>(items: &'a [Item], f: &mut impl FnMut(&'a Item)) {
    for it in items {
        f(it);
        if let Item::Folder(folder) = it {
            walk(&folder.items, f)
        }
    }
}

/// Changes are published only by the owner of the profile lock, after persistence.
#[derive(Debug)]
pub struct Outcome {
    pub reply: Value,
    pub changed: Vec<Uuid>,
    pub removed: Vec<Uuid>,
}
impl Outcome {
    fn plain(reply: Value) -> Self {
        Self {
            reply,
            changed: vec![],
            removed: vec![],
        }
    }
}

/// Call with the profile lock held. The caller also holds it for GUI writes and grants.
pub fn execute(
    dir: &Path,
    store: &dyn CollectionStore,
    mut config: McpConfig,
    tool: &str,
    args: &Value,
    cancelled: &dyn Fn() -> bool,
) -> Result<Outcome> {
    if !config.enabled {
        return Err(WireError::new(Code::Disabled, "MCP is off"));
    }
    schema::validate(tool, args)?;
    let records = store.catalog_snapshot();
    let access = &config.catalog;
    if schema::READS.contains(&tool) {
        return read::page(dir, &records, &config, tool, args).map(Outcome::plain);
    }
    let op = id(&args["operation_id"])?;
    let preview = args["dry_run"]
        .as_bool()
        .unwrap_or(tool.starts_with("delete_"));
    let mut canonical = args.clone();
    canonical.sort_all_objects();
    let hash = digest(&(tool, canonical));
    edit::authorize(access, tool, args)?;
    if let Some(old) = storage::receipt(dir, op)? {
        if old.digest != hash {
            return Err(conflict("operation_id_reused", "/operation_id"));
        }
        return Ok(Outcome::plain(old.reply));
    }
    let mut plan = edit::plan(&records, &mut config, tool, args)?;
    let before = plan.before;
    let mut after = Vec::new();
    for collection in plan.after {
        let old = before.iter().find(|r| r.collection.id == collection.id);
        after.push(Record::updated(old, collection));
    }
    let changed: Vec<_> = after
        .iter()
        .filter(|r| !before.iter().any(|b| b == *r))
        .map(|r| r.collection.id.0)
        .collect();
    let removed: Vec<_> = before
        .iter()
        .filter(|r| !after.iter().any(|n| n.collection.id == r.collection.id))
        .map(|r| r.collection.id.0)
        .collect();
    let noop = changed.is_empty() && removed.is_empty();
    let approvals = storage::execution_keys(&records);
    let next = storage::execution_keys(&after);
    let prior = storage::execution_keys(&before);
    let invalidated = prior
        .iter()
        .filter(|(k, v)| config.allowed_request_ids.contains(k) && next.get(k) != Some(*v))
        .map(|(k, _)| *k)
        .collect::<Vec<_>>();
    for req in &invalidated {
        config.allowed_request_ids.remove(req);
    }
    // Never inherit a grant through a copy, import or relocation.
    storage::bind(&mut config, &approvals);
    plan.counts
        .insert("send_grants_invalidated", invalidated.len());
    let mut reply = json!({"status":if preview {"preview"}else if noop {"unchanged"}else{"committed"},
        "operation_id":op,"counts":plan.counts,"warnings":plan.warnings});
    if !plan.missing.is_empty() {
        reply["missing_inputs"] = json!(plan.missing);
    }
    if !preview && !plan.refs.is_empty() {
        reply["refs"] = json!(plan.refs);
    }
    let version = (!preview && !noop && !before.is_empty()).then(Uuid::new_v4);
    if let Some(v) = version {
        reply["previous_version_id"] = json!(v);
    }
    let tombstone = Uuid::new_v4().to_string();
    let targets = if preview { &before } else { &after };
    if targets.len() > 1 {
        reply["targets"] = json!(targets
            .iter()
            .map(|r| json!({"collection_id":r.collection.id.0,"revision":r.revision()}))
            .collect::<Vec<_>>());
    } else if let Some(r) = targets.first() {
        reply["collection_id"] = json!(r.collection.id.0);
        reply["revision"] = json!(r.revision());
    } else if let Some(root) = removed.first() {
        reply["collection_id"] = json!(root);
        reply["revision"] = json!(tombstone);
    }
    if serde_json::to_vec(&reply).map_or(true, |b| {
        b.len() + 256 > crate::agent::frame::MAX_FRAME_BYTES
    }) {
        return Err(WireError::new(
            Code::ResultTooLarge,
            "Split the change into smaller batches.",
        ));
    }
    if preview {
        return Ok(Outcome::plain(reply));
    }
    if cancelled() {
        return Err(WireError::new(Code::Cancelled, "Cancelled"));
    }
    let receipt = Receipt {
        digest: hash,
        reply: reply.clone(),
    };
    let batch = storage::Batch {
        before,
        after,
        config,
        operation_id: op,
        receipt,
        version,
        reason: tool.into(),
    };
    store.commit_catalog(batch, cancelled)?;
    Ok(Outcome {
        reply,
        changed,
        removed,
    })
}
#[cfg(test)]
mod tests;
