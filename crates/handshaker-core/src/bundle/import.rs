//! Load one native export, or assemble one Postman migration from loose files,
//! data dumps and zipped Native Git workspaces. Archive entries are never extracted.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use serde_json::Value;
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use super::{postman, validate, Bundle, PostmanImport};
use crate::{env::Environment, persist::parse_envelope, CoreError};

mod native_auth;
mod native_git;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub struct ImportFile {
    pub bundle: Bundle,
    pub postman: Vec<PostmanImport>,
    pub fingerprint: String,
}

// The budget applies to actual decoded bytes, even for compressed entries.
const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 50_000;

fn invalid(message: &str) -> CoreError {
    CoreError::InvalidTarget(message.into())
}

fn io_error(error: std::io::Error) -> CoreError {
    CoreError::Persistence(error.to_string())
}

#[derive(Default)]
struct Reader {
    bytes: u64,
    files: usize,
    digest: Sha256,
    documents: Vec<(PathBuf, Value)>,
    native: Option<Bundle>,
}

impl Reader {
    fn read(&mut self, path: &Path, file: impl Read, standalone: bool) -> Result<(), CoreError> {
        self.files += 1;
        if self.files > MAX_ENTRIES {
            return Err(invalid("Too many files in the import."));
        }
        let mut bytes = vec![];
        file.take(MAX_BYTES - self.bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        self.bytes += bytes.len() as u64;
        if self.bytes > MAX_BYTES {
            return Err(invalid("The import exceeds 128 MiB of uncompressed data."));
        }
        // Length-prefix both the path (names also define the Native Git tree)
        // and the data, so confirmation is bound to the entire selection.
        for part in [path.as_os_str().as_encoded_bytes(), &bytes] {
            self.digest.update((part.len() as u64).to_le_bytes());
            self.digest.update(part);
        }
        let data = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        if native_git::matches(path) {
            let doc =
                serde_yaml_ng::from_slice(data).map_err(|_| invalid("Invalid Postman YAML."))?;
            self.documents.push((path.to_owned(), doc));
            return Ok(());
        }
        let mut doc: Value = serde_json::from_slice(data).map_err(|e| {
            CoreError::Persistence(format!(
                "Invalid JSON at line {}, column {}.",
                e.line(),
                e.column()
            ))
        })?;
        if doc.get("schema_version").is_some() {
            if !standalone {
                return Err(invalid("Import a Handshaker export separately."));
            }
            drop(doc);
            self.native = Some(validate(parse_envelope(data, path)?)?);
            return Ok(());
        }
        // The API wraps the same documents that the export UI writes directly.
        for key in ["collection", "environment", "globals"] {
            if doc[key].is_object() {
                doc = doc[key].take();
                if key != "collection" {
                    doc["_postman_variable_scope"] = key.into();
                }
                break;
            }
        }
        if doc.get("_postman_variable_scope").is_none() && doc["values"].is_array() {
            if let Some(scope) = scope(path) {
                doc["_postman_variable_scope"] = scope.into();
            }
        }
        self.documents.push((path.to_owned(), doc));
        Ok(())
    }

    fn archive(&mut self, file: File) -> Result<(), CoreError> {
        let mut zip = ZipArchive::new(file).map_err(|_| invalid("Invalid Postman ZIP file."))?;
        if zip.len() > MAX_ENTRIES {
            return Err(invalid("Too many entries in the Postman ZIP file."));
        }
        for i in 0..zip.len() {
            let entry = zip
                .by_index(i)
                .map_err(|_| invalid("Cannot read the Postman ZIP file."))?;
            let path = entry
                .enclosed_name()
                .ok_or_else(|| invalid("Invalid path in Postman ZIP file."))?;
            if !entry.is_file() || path.starts_with("__MACOSX") {
                continue;
            }
            if path.components().count() > 48 {
                return Err(invalid("Too many nested folders in the Postman ZIP file."));
            }
            if relevant(&path) || (path.parent() == Some(Path::new("")) && json_file(&path)) {
                self.read(&path, entry, false)?;
            }
        }
        Ok(())
    }
}

fn parent(path: &Path) -> Option<&str> {
    path.parent()?.file_name()?.to_str()
}

fn scope(path: &Path) -> Option<&'static str> {
    let stem = path.file_stem()?.to_str()?;
    if stem.ends_with(".postman_environment")
        || matches!(parent(path), Some("environment" | "environments"))
    {
        Some("environment")
    } else if stem.ends_with(".postman_globals")
        || matches!(parent(path), Some("globals" | "global"))
    {
        Some("globals")
    } else {
        None
    }
}

fn json_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("json"))
        && !path.ends_with("archive.json")
}

fn zip_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
}

fn relevant(path: &Path) -> bool {
    native_git::matches(path)
        || (json_file(path)
            && (matches!(parent(path), Some("collection" | "collections"))
                || scope(path).is_some()
                || path
                    .file_stem()
                    .is_some_and(|s| s.to_string_lossy().ends_with(".postman_collection"))))
}

pub fn read_import(paths: &[String]) -> Result<ImportFile, CoreError> {
    read_import_for_profile(paths, &[])
}

/// Native backups keep Postman identities alongside legacy name-only rows.
/// Match known sources to their current local names and reserve every original
/// name before allocating suffixes for unrelated sources with the same name.
fn distinguish_environments(
    environments: &mut [Environment],
    existing: &[Environment],
) -> Result<(), CoreError> {
    if environments.is_empty() {
        return Ok(());
    }
    let mut destinations = HashMap::new();
    let mut assigned = HashSet::new();
    for env in existing {
        if let Some(source) = env.postman_source {
            if destinations.insert(source, &env.name).is_some() {
                return Err(CoreError::EnvironmentImportConflict);
            }
            assigned.insert(env.name.clone());
        }
    }
    let mut reserved: HashSet<_> = environments
        .iter()
        .chain(existing)
        .map(|e| e.name.clone())
        .collect();
    let mut sourced = vec![];
    for env in environments.iter_mut() {
        if let Some(source) = env.postman_source {
            sourced.push((source, env));
        } else {
            // Legacy backups update by name, even if the local row now has an ID.
            assigned.insert(env.name.clone());
        }
    }
    // Disambiguate in source order without changing the order in the preview.
    sourced.sort_by_key(|(source, _)| *source);
    let mut seen = HashSet::new();
    let mut suffixes = HashMap::new();
    for (source, env) in sourced {
        if !seen.insert(source) {
            return Err(invalid(
                "The same Postman environment was selected more than once.",
            ));
        }
        if let Some(name) = destinations.get(&source) {
            env.name.clone_from(name);
        } else if !assigned.insert(env.name.clone()) {
            let last = suffixes.entry(env.name.clone()).or_insert(1_u32);
            loop {
                *last += 1;
                let candidate = format!("{} ({last})", env.name);
                if reserved.insert(candidate.clone()) {
                    env.name = candidate;
                    break;
                }
            }
        }
    }
    // A rename can point a tagged row at a name also claimed by a legacy row.
    let mut names = HashSet::new();
    if environments.iter().any(|env| !names.insert(&env.name)) {
        return Err(CoreError::EnvironmentImportConflict);
    }
    Ok(())
}

/// Match environments against persistent source IDs before preview and apply.
pub fn read_import_for_profile(
    paths: &[String],
    existing: &[Environment],
) -> Result<ImportFile, CoreError> {
    let mut reader = Reader::default();
    let mut documents = Vec::new();
    for path in paths.iter().map(Path::new) {
        let selected = path.as_os_str().as_encoded_bytes();
        reader.digest.update((selected.len() as u64).to_le_bytes());
        reader.digest.update(selected);
        let file = File::open(path).map_err(io_error)?;
        if zip_file(path) {
            reader.archive(file)?;
        } else {
            reader.read(path, file, paths.len() == 1)?;
        }
        documents.extend(native_git::assemble(
            std::mem::take(&mut reader.documents),
            path,
        )?);
    }

    let mut postman = vec![];
    let native = reader.native.is_some();
    let mut bundle = reader.native.unwrap_or_else(|| Bundle::new(vec![], vec![]));
    let mut sources = HashSet::new();
    for (path, doc) in documents {
        let preview = postman::convert(&doc, &path.to_string_lossy(), &mut bundle)?;
        if let Some(id) = preview.collection_id {
            if !sources.insert(id) {
                return Err(invalid(
                    "The same Postman collection was selected more than once.",
                ));
            }
        }
        postman.push(preview);
    }
    if postman.is_empty() && !native {
        return Err(invalid(
            "No Postman collections, environments or globals were found.",
        ));
    }
    if native {
        native_auth::restore_environments(&mut bundle, existing)?;
    } else {
        distinguish_environments(&mut bundle.environments, existing)?;
        let active = postman
            .iter_mut()
            .filter(|e| e.kind != postman::PostmanKind::Collection && !e.skipped_everything());
        for (entry, env) in active.zip(&bundle.environments) {
            entry.name.clone_from(&env.name);
        }
    }
    // A concurrent rename or import may have changed the destinations since preview.
    for env in &bundle.environments {
        reader.digest.update((env.name.len() as u64).to_le_bytes());
        reader.digest.update(env.name.as_bytes());
    }
    Ok(ImportFile {
        bundle,
        postman,
        fingerprint: format!("{:x}", reader.digest.finalize()),
    })
}
