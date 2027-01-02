//! Profile-local catalog management. No network, reflection or secret resolution.
pub mod coordinator;
mod edit;
mod history;
mod policy;
mod read;
pub mod schema;
pub mod storage;
pub mod versions;

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use uuid::Uuid;

use crate::{
    agent_wire::{WireError, WireErrorCode as Code},
    collections::{Collection, CollectionStore, Item},
    error::CoreError,
    mcp::McpConfig,
};
use policy::{CatalogPolicy, Denial};
use storage::{Receipt, Record};

type Result<T> = std::result::Result<T, WireError>;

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
/// Prefix only relative policy paths. Validation errors already carry their own paths.
fn under(prefix: &str, mut err: WireError) -> WireError {
    if err.code == Code::NotAllowed {
        let suffix = err.field_path.as_deref().unwrap_or_default();
        err.field_path = Some(format!("{prefix}{suffix}"));
    }
    err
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
/// An unfinished commit. Only startup recovery can resolve it, so suggest nothing else.
pub fn recovery_required() -> WireError {
    WireError::new(Code::Storage, CoreError::RecoveryRequired.to_string())
}
/// Omit the parser's detail, which can quote the file.
pub fn settings_unreadable() -> WireError {
    WireError::new(
        Code::ConfigCorrupt,
        "Cannot read MCP settings. Check mcp_config.json in the Handshaker data directory.",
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

/// Changes are published only by the [`coordinator`], after persistence.
#[derive(Debug)]
pub struct Outcome {
    pub reply: Value,
    /// The catalog or its current history point changed in storage.
    pub committed: bool,
    pub changed: Vec<Uuid>,
    pub removed: Vec<Uuid>,
}
impl Outcome {
    fn plain(reply: Value) -> Self {
        Self {
            reply,
            committed: false,
            changed: vec![],
            removed: vec![],
        }
    }
}

/// Only the [`coordinator`] calls this, with the profile lock held.
pub(crate) fn execute(
    dir: &Path,
    store: &dyn CollectionStore,
    mut config: McpConfig,
    environments: &[crate::env::Environment],
    tool: &str,
    args: &Value,
    cancelled: &dyn Fn() -> bool,
) -> Result<Outcome> {
    if !config.enabled {
        return Err(WireError::new(Code::Disabled, "MCP is off"));
    }
    schema::validate(tool, args)?;
    let deleting = matches!(tool, "delete_collection" | "delete_collection_entries");
    if deleting && !config.allow_deletion {
        return Err(Denial::DeletionDisabled.at(""));
    }
    let records = store.catalog_snapshot();
    let policy = CatalogPolicy::new(&config, environments);
    if schema::READS.contains(&tool) {
        return read::page(dir, &records, &policy, tool, args).map(Outcome::plain);
    }
    let op = id(&args["operation_id"])?;
    let preview = args["dry_run"].as_bool().unwrap_or(deleting);
    let mut canonical = args.clone();
    canonical.sort_all_objects();
    let hash = digest(&(tool, canonical));
    if let Some(old) = storage::receipt(dir, op)? {
        if old.digest != hash {
            return Err(conflict("operation_id_reused", "/operation_id"));
        }
        return Ok(Outcome::plain(old.reply));
    }
    let mut plan = edit::plan(&records, &policy, tool, args)?;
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
    let invalidated = reconcile_grants(&mut config, &records, &before, &after);
    plan.counts.insert("send_grants_invalidated", invalidated);
    let mut reply = json!({"status":if preview {"preview"}else if noop {"unchanged"}else{"committed"},
        "operation_id":op,"counts":plan.counts,"warnings":plan.warnings});
    if !plan.missing.is_empty() {
        reply["missing_inputs"] = json!(plan.missing);
    }
    if !preview && !plan.refs.is_empty() {
        reply["refs"] = json!(plan.refs);
    }
    let version = (!preview && !noop).then(Uuid::new_v4);
    if let Some(new_id) = version.filter(|_| !before.is_empty()) {
        // Field edits have a separate, replaceable recovery copy. A structural
        // change creates a child, and its previous ID refers to the parent.
        let prior = if tool == "edit_collection" && !history::structural(&before, &after) {
            new_id
        } else {
            versions::current_id(dir)
                .map_err(|_| storage_error())?
                .unwrap_or_else(Uuid::new_v4)
        };
        reply["previous_version_id"] = json!(prior);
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
        environments: vec![],
        before,
        after,
        config,
        operation_id: op,
        receipt,
        version,
        reason: tool.into(),
    };
    store.commit_catalog(batch, cancelled)?;
    // An unchanged edit only stores its receipt for a retry.
    Ok(Outcome {
        reply,
        committed: !noop,
        changed,
        removed,
    })
}
/// Bind legacy approvals to the live state before considering any replacements.
/// A recovered request must never inherit an approval by reusing its UUID.
fn reconcile_grants(
    config: &mut McpConfig,
    live: &[Record],
    before: &[Record],
    after: &[Record],
) -> usize {
    storage::bind(config, &storage::execution_keys(live));
    let prior = storage::execution_keys(before);
    let next = storage::execution_keys(after);
    let granted = config.allowed_request_ids.len();
    config
        .allowed_request_ids
        .retain(|id| prior.get(id) == next.get(id));
    if let Some(approvals) = &mut config.approvals {
        approvals.retain(|id, _| config.allowed_request_ids.contains(id));
    }
    granted - config.allowed_request_ids.len()
}
#[cfg(test)]
mod coordinator_tests;
#[cfg(test)]
mod tests;
