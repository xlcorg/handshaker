//! IPC mirror of [`handshaker_core::mcp::McpConfig`].
//!
//! Ids cross the bridge as hyphenated UUID strings. `usize` / `u64` ceilings are
//! `u32` here — specta rejects `u64`, and both clamps fit.

use std::collections::BTreeSet;

use handshaker_core::mcp::McpConfig;
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

/// Inclusive timeout clamp: 1s … 300s.
pub const TIMEOUT_MIN_MS: u64 = 1_000;
pub const TIMEOUT_MAX_MS: u64 = 300_000;
/// Inclusive body clamp: 1 KiB … 4 MiB.
pub const RESPONSE_MIN_BYTES: usize = 1_024;
pub const RESPONSE_MAX_BYTES: usize = 4_194_304;

/// What an MCP client is allowed to see and call. Returned by `mcp_config_get`
/// (inside [`McpConfigStateIpc`]) and sent to `mcp_config_set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpConfigIpc {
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
    config: McpConfig,
    env_ids: &BTreeSet<Uuid>,
    request_ids: &BTreeSet<Uuid>,
) -> McpConfig {
    McpConfig {
        enabled: config.enabled,
        allowed_env_ids: config
            .allowed_env_ids
            .intersection(env_ids)
            .copied()
            .collect(),
        allowed_request_ids: config
            .allowed_request_ids
            .intersection(request_ids)
            .copied()
            .collect(),
        default_timeout_ms: config
            .default_timeout_ms
            .clamp(TIMEOUT_MIN_MS, TIMEOUT_MAX_MS),
        max_response_bytes: config
            .max_response_bytes
            .clamp(RESPONSE_MIN_BYTES, RESPONSE_MAX_BYTES),
        extra_redacted_headers: dedupe_headers(config.extra_redacted_headers),
    }
}

fn uuids_to_strings(ids: &BTreeSet<Uuid>) -> Vec<String> {
    ids.iter().map(ToString::to_string).collect()
}

fn parse_uuids(ids: &[String]) -> BTreeSet<Uuid> {
    ids.iter()
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect()
}

/// Trim, drop blanks, and collapse ASCII-case-insensitive duplicates. The first
/// spelling wins — the MCP server compares header names the same way.
fn dedupe_headers(headers: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for header in headers {
        let trimmed = header.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
        }
    }
    out
}
