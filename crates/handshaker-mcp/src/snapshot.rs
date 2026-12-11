//! Read-only view of a Handshaker data directory (or an export bundle).
//!
//! None of these reads create directories, quarantine corrupt files, or rewrite
//! indexes. A corrupt collection or history file is skipped. A corrupt
//! `environments.json` or `mcp_config.json` fails the call and stays on disk.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use handshaker_core::bundle::read_bundle;
use handshaker_core::collections::Collection;
use handshaker_core::env::Environment;
use handshaker_core::history::CallRecord;
use handshaker_core::mcp::{load_mcp_config, McpConfig};
use handshaker_core::persist::read_json;
use handshaker_core::CoreError;

pub struct Snapshot {
    pub config: McpConfig,
    pub collections: Vec<Collection>,
    pub environments: Vec<Environment>,
    pub history: Vec<CallRecord>,
}

/// `bundle`, when set, supplies collections and environments. Config and
/// history always come from `data_dir`.
pub fn load(data_dir: &Path, bundle: Option<&Path>) -> Result<Snapshot, CoreError> {
    let config = load_mcp_config(data_dir)?;
    let (collections, environments) = match bundle {
        Some(path) => {
            let bundle = read_bundle(path)?;
            (bundle.collections, bundle.environments)
        }
        None => (
            read_collections(&data_dir.join("collections"))?,
            read_environments(data_dir)?,
        ),
    };
    let history = read_history(&data_dir.join("history"))?;
    Ok(Snapshot {
        config,
        collections,
        environments,
        history,
    })
}

fn read_collections(dir: &Path) -> Result<Vec<Collection>, CoreError> {
    let mut collections = Vec::new();
    let mut seen = HashSet::new();
    for path in json_files(dir)? {
        match read_json::<Collection>(&path) {
            Ok(collection) if seen.insert(collection.id) => collections.push(collection),
            Ok(_) => {}
            Err(err) => {
                eprintln!("handshaker-mcp: skipping {}: {err}", path.display());
            }
        }
    }
    Ok(collections)
}

fn read_environments(data_dir: &Path) -> Result<Vec<Environment>, CoreError> {
    let path = data_dir.join("environments.json");
    let mut list: Vec<Environment> = handshaker_core::persist::read_json_or_default(&path)?;
    let mut seen = HashSet::new();
    list.retain(|env| seen.insert(env.name.clone()));
    Ok(list)
}

fn read_history(dir: &Path) -> Result<Vec<CallRecord>, CoreError> {
    let mut records = Vec::new();
    for path in json_files(dir)? {
        if path.file_name().and_then(|name| name.to_str()) == Some("index.json") {
            continue;
        }
        match read_json::<CallRecord>(&path) {
            Ok(record) => records.push(record),
            Err(err) => eprintln!("handshaker-mcp: skipping {}: {err}", path.display()),
        }
    }
    records.sort_by(|left, right| {
        right
            .started_at_ms
            .total_cmp(&left.started_at_ms)
            .then_with(|| right.id.0.cmp(&left.id.0))
    });
    Ok(records)
}

/// `*.json` directly inside `dir`. A missing directory is empty — it is not created.
fn json_files(dir: &Path) -> Result<Vec<std::path::PathBuf>, CoreError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)
        .map_err(|err| CoreError::Persistence(format!("read {}: {err}", dir.display())))?
    {
        let path = entry
            .map_err(|err| CoreError::Persistence(format!("read {}: {err}", dir.display())))?
            .path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}
