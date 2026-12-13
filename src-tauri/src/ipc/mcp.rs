//! IPC mirror of [`handshaker_core::mcp::McpConfig`].
//!
//! Ids cross the bridge as hyphenated UUID strings. `usize` / `u64` ceilings are
//! `u32` here — specta rejects `u64`, and both clamps fit.

use std::collections::BTreeSet;

use handshaker_core::mcp::McpConfig;
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

/// What an MCP client is allowed to see and call. Returned by `mcp_config_get`
/// (inside [`McpConfigStateIpc`]) and sent to `mcp_config_set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpConfigIpc {
    #[specta(optional)]
    pub catalog: Option<CatalogPermissionsIpc>,
    #[specta(optional)]
    pub execution_revisions: Option<std::collections::BTreeMap<String, String>>,
    #[specta(optional)]
    pub catalog_revision: Option<u64>,
    pub enabled: bool,
    pub allowed_env_ids: Vec<String>,
    pub allowed_request_ids: Vec<String>,
    pub default_timeout_ms: u32,
    pub max_response_bytes: u32,
    pub extra_redacted_headers: Vec<String>,
}

/// One current environment and the stable id [`handshaker_core::mcp::environment_id`]
/// derives from its name. The frontend never recomputes that UUID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpEnvironmentIpc {
    pub name: String,
    pub id: String,
}

/// Config plus the environments that exist right now, so a settings checkbox
/// can use the core id without a second command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpConfigStateIpc {
    pub config: McpConfigIpc,
    pub environments: Vec<McpEnvironmentIpc>,
}

/// Resolved `handshaker-mcp` launch path and the app data directory, for the
/// `.cursor/mcp.json` snippet. `data_dir_is_default` is true when `--data-dir`
/// would repeat the server's own default and should be omitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpBinaryPathIpc {
    pub path: String,
    pub data_dir: String,
    pub data_dir_is_default: bool,
}

impl McpConfigIpc {
    pub fn from_core(config: &McpConfig) -> Self {
        Self {
            catalog: Some((&config.catalog).into()),
            execution_revisions: None,
            catalog_revision: None,
            enabled: config.enabled,
            allowed_env_ids: uuids_to_strings(&config.allowed_env_ids),
            allowed_request_ids: uuids_to_strings(&config.allowed_request_ids),
            default_timeout_ms: u32::try_from(config.default_timeout_ms).unwrap_or(u32::MAX),
            max_response_bytes: u32::try_from(config.max_response_bytes).unwrap_or(u32::MAX),
            extra_redacted_headers: config.extra_redacted_headers.clone(),
        }
    }

    /// Parse the wire form into a core config. Unknown id strings are dropped.
    /// Clamping and pruning against live stores happen in [`normalize_mcp_config`].
    pub fn into_core(self) -> McpConfig {
        McpConfig {
            catalog: self.catalog.unwrap_or_default().into(),
            approvals: self.execution_revisions.map(|m| {
                m.into_iter()
                    .filter_map(|(k, v)| Some((Uuid::parse_str(&k).ok()?, v)))
                    .collect()
            }),
            enabled: self.enabled,
            allowed_env_ids: parse_uuids(&self.allowed_env_ids),
            allowed_request_ids: parse_uuids(&self.allowed_request_ids),
            default_timeout_ms: u64::from(self.default_timeout_ms),
            max_response_bytes: self.max_response_bytes as usize,
            extra_redacted_headers: self.extra_redacted_headers,
        }
    }
}

/// Drop ids that are not in the current environment / saved-request sets, dedupe
/// header names, and clamp the numeric ceilings.
pub fn normalize_mcp_config(
    mut config: McpConfig,
    env_ids: &BTreeSet<Uuid>,
    request_ids: &BTreeSet<Uuid>,
) -> McpConfig {
    config.allowed_env_ids.retain(|id| env_ids.contains(id));
    config
        .allowed_request_ids
        .retain(|id| request_ids.contains(id));
    config.normalized()
}

fn uuids_to_strings(ids: &BTreeSet<Uuid>) -> Vec<String> {
    ids.iter().map(ToString::to_string).collect()
}

fn parse_uuids(ids: &[String]) -> BTreeSet<Uuid> {
    ids.iter()
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CatalogPermissionsIpc {
    pub create: bool,
    pub new_roots: Vec<String>,
    pub roots: std::collections::BTreeMap<String, Vec<String>>,
    pub shared: std::collections::BTreeMap<String, Vec<String>>,
}
impl From<&handshaker_core::catalog::Access> for CatalogPermissionsIpc {
    fn from(a: &handshaker_core::catalog::Access) -> Self {
        Self {
            create: a.create,
            new_roots: a.new_roots.iter().cloned().collect(),
            roots: a
                .roots
                .iter()
                .map(|(id, rights)| (id.to_string(), rights.iter().cloned().collect()))
                .collect(),
            shared: a
                .shared
                .iter()
                .map(|(id, keys)| (id.to_string(), keys.iter().cloned().collect()))
                .collect(),
        }
    }
}
impl From<CatalogPermissionsIpc> for handshaker_core::catalog::Access {
    fn from(a: CatalogPermissionsIpc) -> Self {
        let rights = |r: &String| handshaker_core::catalog::RIGHTS.contains(&r.as_str());
        Self {
            create: a.create,
            new_roots: a
                .new_roots
                .into_iter()
                .filter(rights)
                .filter(|r| r != "delete")
                .collect(),
            roots: a
                .roots
                .into_iter()
                .filter_map(|(id, r)| {
                    Some((
                        Uuid::parse_str(&id).ok()?,
                        r.into_iter().filter(rights).collect(),
                    ))
                })
                .collect(),
            shared: a
                .shared
                .into_iter()
                .filter_map(|(id, r)| Some((Uuid::parse_str(&id).ok()?, r.into_iter().collect())))
                .collect(),
        }
    }
}
