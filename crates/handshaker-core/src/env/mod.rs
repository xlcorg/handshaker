//! Environment state — named variable sets.
//!
//! Storage abstraction lives in this module; the in-memory implementation lives
//! in [`in_memory`]. Active-env tracking is *not* a core concept — it's a Tauri
//! session concept handled in `src-tauri/src/state.rs`.

use indexmap::IndexMap;

use crate::error::CoreError;
use serde::{Deserialize, Serialize};
use std::sync::RwLockWriteGuard;

pub mod file_store;
pub mod in_memory;

/// Named variable set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    pub name: String,
    pub variables: IndexMap<String, String>,
    /// Optional palette-key color marker (e.g. "red"). `None` ⇒ frontend derives a
    /// default from the name. Stored opaquely; not validated here.
    #[serde(default)]
    pub color: Option<String>,
    /// Opaque Postman source identity. It survives local edits and never stores the export path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postman_source: Option<uuid::Uuid>,
}

/// Storage abstraction for environments. Implementations:
/// [`in_memory::InMemoryEnvironmentStore`], [`file_store::FileEnvironmentStore`].
/// List order is canonical (user-meaningful) and must be preserved by impls.
pub trait EnvironmentStore: Send + Sync {
    /// Environments in user order.
    fn list(&self) -> Vec<Environment>;
    fn get(&self, name: &str) -> Option<Environment>;
    /// Existing name ⇒ replace in place (position preserved). New name ⇒ append.
    fn upsert(&self, env: Environment) -> Result<(), CoreError>;
    /// Replace an existing environment in place, retaining its import identity.
    fn rename(&self, previous: &str, env: Environment) -> Result<(), CoreError>;
    /// Merge the whole batch by name in one write. Returns (added, updated).
    fn merge_import(&self, imported: Vec<Environment>) -> Result<(u32, u32), CoreError>;
    /// Keep concurrent writers out until the catalog has committed the same import.
    fn prepare_import(&self, imported: Vec<Environment>) -> Result<PendingImport<'_>, CoreError>;
    /// Order-preserving removal. Idempotent for unknown names.
    fn delete(&self, name: &str) -> Result<(), CoreError>;
    /// Rearrange the whole set to exactly `names` — must be a permutation of
    /// the current name set, otherwise `CoreError::InvalidTarget`.
    fn reorder(&self, names: &[String]) -> Result<(), CoreError>;
}

/// Validate an env name per master spec §5.2.
pub(crate) fn validate_env_name(name: &str) -> Result<(), CoreError> {
    if name.is_empty() {
        return Err(CoreError::InvalidTarget(format!("invalid env name `{name}`")));
    }
    Ok(())
}

fn rename_in_place(current: &mut [Environment], previous: &str, mut env: Environment) -> Result<(), CoreError> {
    validate_env_name(&env.name)?;
    if env.name != previous && current.iter().any(|e| e.name == env.name) {
        return Err(CoreError::InvalidTarget(format!("environment already exists: `{}`", env.name)));
    }
    let slot = current.iter_mut().find(|e| e.name == previous)
        .ok_or_else(|| CoreError::InvalidTarget(format!("no such env: `{previous}`")))?;
    env.postman_source = slot.postman_source;
    *slot = env;
    Ok(())
}

pub struct PendingImport<'a> {
    guard: RwLockWriteGuard<'a, Vec<Environment>>,
    pub(crate) next: Vec<Environment>,
    added: u32,
    updated: u32,
}

impl<'a> PendingImport<'a> {
    fn new(guard: RwLockWriteGuard<'a, Vec<Environment>>, imported: Vec<Environment>) -> Result<Self, CoreError> {
        let (next, added, updated) = merged_import(&guard, imported)?;
        Ok(Self { guard, next, added, updated })
    }

    pub(crate) fn publish(mut self) -> (u32, u32) {
        *self.guard = self.next;
        (self.added, self.updated)
    }
}

fn merged_import(
    current: &[Environment],
    imported: Vec<Environment>,
) -> Result<(Vec<Environment>, u32, u32), CoreError> {
    // A rename between reading the files and acquiring the write lock must
    // never recreate the old name with the same Postman identity.
    let mut destinations: std::collections::HashMap<_, _> = current.iter()
        .filter_map(|env| env.postman_source.map(|id| (id, &env.name)))
        .collect();
    for env in &imported {
        validate_env_name(&env.name)?;
        if let Some(id) = env.postman_source {
            if destinations.insert(id, &env.name).is_some_and(|name| name != &env.name) {
                return Err(CoreError::InvalidTarget("Environment name changed. Review the import again.".into()));
            }
        }
    }

    let mut next: IndexMap<_, _> = current.iter().map(|e| (e.name.clone(), e.clone())).collect();
    let mut added = 0;
    let mut updated = 0;
    for env in imported {
        if let Some(existing) = next.get_mut(&env.name) {
            if let Some(source) = env.postman_source {
                if existing.postman_source.is_some_and(|id| id != source) {
                    return Err(CoreError::InvalidTarget("Environment source changed. Review the import again.".into()));
                }
                existing.postman_source = Some(source);
            }
            existing.variables.extend(env.variables);
            if env.color.is_some() {
                existing.color = env.color;
            }
            updated += 1;
        } else {
            next.insert(env.name.clone(), env);
            added += 1;
        }
    }
    Ok((next.into_values().collect(), added, updated))
}

/// Validate `names` as an exact permutation of `current`'s names and return
/// `current` rearranged to that order. Shared by store impls.
pub(crate) fn reordered(
    current: &[Environment],
    names: &[String],
) -> Result<Vec<Environment>, CoreError> {
    if names.len() != current.len() {
        return Err(CoreError::InvalidTarget(format!(
            "reorder: expected {} names, got {}",
            current.len(),
            names.len()
        )));
    }
    let mut remaining: Vec<&Environment> = current.iter().collect();
    let mut next = Vec::with_capacity(current.len());
    for name in names {
        match remaining.iter().position(|e| &e.name == name) {
            Some(i) => next.push(remaining.remove(i).clone()),
            None => {
                return Err(CoreError::InvalidTarget(format!(
                    "reorder: unknown or duplicate name `{name}`"
                )))
            }
        }
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation_accepts_typical() {
        assert!(validate_env_name("Default").is_ok());
        assert!(validate_env_name("prod_eu").is_ok());
        assert!(validate_env_name("_internal").is_ok());
        assert!(validate_env_name("env-1").is_ok());
    }

    #[test]
    fn name_validation_rejects_empty() {
        assert!(validate_env_name("").is_err());
    }

    #[test]
    fn name_validation_accepts_any_non_empty() {
        // Validation now only guards against empty names; everything else is allowed.
        assert!(validate_env_name("1bad").is_ok());
        assert!(validate_env_name("with space").is_ok());
        assert!(validate_env_name("with.dot").is_ok());
    }

    fn env(name: &str) -> Environment {
        Environment { name: name.into(), variables: IndexMap::new(), color: None, postman_source: None }
    }

    #[test]
    fn reordered_rearranges() {
        let cur = vec![env("a"), env("b"), env("c")];
        let next = reordered(&cur, &["c".into(), "a".into(), "b".into()]).unwrap();
        let names: Vec<_> = next.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["c", "a", "b"]);
    }

    #[test]
    fn reordered_rejects_wrong_length() {
        let cur = vec![env("a"), env("b")];
        assert!(reordered(&cur, &["a".into()]).is_err());
    }

    #[test]
    fn reordered_rejects_unknown_name() {
        let cur = vec![env("a"), env("b")];
        assert!(reordered(&cur, &["a".into(), "ghost".into()]).is_err());
    }

    #[test]
    fn reordered_rejects_duplicate_name() {
        let cur = vec![env("a"), env("b")];
        assert!(reordered(&cur, &["a".into(), "a".into()]).is_err());
    }
}
