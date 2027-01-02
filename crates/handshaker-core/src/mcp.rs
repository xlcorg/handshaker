//! MCP allowlist persisted as `mcp_config.json`.
//!
//! Same [`Envelope`] as the other stores. The file is the agent's boundary:
//! disabled and empty by default. The app reads it for each agent call.
//! [`store_mcp_config`] is for the desktop app and for tests.
//!
//! Environments are name-keyed in `environments.json`. The allowlist stores a
//! UUID derived from that name so this file can name an environment without a
//! new field on the environment itself.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::persist::{atomic_write_json, read_json_or_default, Envelope};

/// File name under the Handshaker data directory.
pub const MCP_CONFIG_FILE: &str = "mcp_config.json";

/// `https://handshaker.app/mcp-env` under the URL namespace. Fixed so a name
/// always maps to the same id.
fn env_namespace() -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_URL, b"https://handshaker.app/mcp-env")
}

/// Stable id of an environment name. A rename is a new id; the environment file
/// is unchanged.
pub fn environment_id(name: &str) -> Uuid {
    Uuid::new_v5(&env_namespace(), name.as_bytes())
}

fn default_timeout_ms() -> u64 {
    15_000
}

fn default_max_response_bytes() -> usize {
    65_536
}

/// What an MCP client is allowed to see and call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfig {
    #[serde(default)]
    pub allow_deletion: bool,
    /// Absent only in pre-catalog profiles. An empty map grants nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<std::collections::BTreeMap<Uuid, String>>,
    /// `false` refuses every tool. The file is off until someone turns it on.
    #[serde(default)]
    pub enabled: bool,
    /// [`environment_id`] values that may be listed and used as the active env.
    #[serde(default)]
    pub allowed_env_ids: BTreeSet<Uuid>,
    /// Saved request ids (`ItemId`) that may be listed, described, and sent.
    #[serde(default)]
    pub allowed_request_ids: BTreeSet<Uuid>,
    /// Ceiling and default for `send_request`'s `timeout_ms`, in milliseconds.
    #[serde(default = "default_timeout_ms")]
    pub default_timeout_ms: u64,
    /// Agent-visible response body cap. Larger bodies are truncated.
    #[serde(default = "default_max_response_bytes")]
    pub max_response_bytes: usize,
    /// Header names redacted in addition to the built-in sensitive set.
    /// Compared ASCII-case-insensitively.
    #[serde(default)]
    pub extra_redacted_headers: Vec<String>,
}

impl McpConfig {
    /// Settings and agent calls use the same bounds and header spelling. Only
    /// settings prunes old IDs: an authorized but deleted object reports NotFound.
    pub fn normalized(mut self) -> Self {
        self.default_timeout_ms = self.default_timeout_ms.clamp(1_000, 300_000);
        self.max_response_bytes = self.max_response_bytes.clamp(1_024, 4_194_304);
        let mut seen = BTreeSet::new();
        self.extra_redacted_headers = self
            .extra_redacted_headers
            .iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty() && seen.insert(name.to_ascii_lowercase()))
            .map(str::to_owned)
            .collect();
        self
    }
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            allow_deletion: false,
            approvals: None,
            enabled: false,
            allowed_env_ids: BTreeSet::new(),
            allowed_request_ids: BTreeSet::new(),
            default_timeout_ms: default_timeout_ms(),
            max_response_bytes: default_max_response_bytes(),
            extra_redacted_headers: Vec::new(),
        }
    }
}

/// `data_dir/mcp_config.json`.
pub fn mcp_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(MCP_CONFIG_FILE)
}

/// Load the config. A missing file is [`McpConfig::default`] and is not created.
/// A corrupt file is an error (it is not quarantined — callers that must not
/// write the disk, the MCP server among them, keep the file where it is).
pub fn load_mcp_config(data_dir: &Path) -> Result<McpConfig, CoreError> {
    read_json_or_default(&mcp_config_path(data_dir)).map_err(|err| match err {
        CoreError::Persistence(detail) => CoreError::ConfigCorrupt(detail),
        other => other,
    })
}

/// Atomically replace `mcp_config.json`. Not for the MCP server.
pub fn store_mcp_config(data_dir: &Path, config: &McpConfig) -> Result<(), CoreError> {
    atomic_write_json(&mcp_config_path(data_dir), &Envelope::new(config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_closed() {
        let cfg = McpConfig::default();
        assert!(!cfg.enabled);
        assert!(!cfg.allow_deletion);
        assert!(cfg.allowed_env_ids.is_empty());
        assert!(cfg.allowed_request_ids.is_empty());
        assert_eq!(cfg.default_timeout_ms, 15_000);
        assert_eq!(cfg.max_response_bytes, 65_536);
        assert!(cfg.extra_redacted_headers.is_empty());
    }

    #[test]
    fn missing_file_is_the_default_and_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = mcp_config_path(dir.path());
        let cfg = load_mcp_config(dir.path()).unwrap();
        assert_eq!(cfg, McpConfig::default());
        assert!(!path.exists());
    }

    #[test]
    fn store_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let env_id = environment_id("prod");
        let request_id = Uuid::from_u128(7);
        let cfg = McpConfig {
            enabled: true,
            allowed_env_ids: BTreeSet::from([env_id]),
            allowed_request_ids: BTreeSet::from([request_id]),
            default_timeout_ms: 4_000,
            max_response_bytes: 128,
            extra_redacted_headers: vec!["X-Custom".into()],
            ..Default::default()
        };
        store_mcp_config(dir.path(), &cfg).unwrap();
        assert_eq!(load_mcp_config(dir.path()).unwrap(), cfg);

        let raw = std::fs::read_to_string(mcp_config_path(dir.path())).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(doc["schema_version"], 1);
        assert_eq!(doc["data"]["enabled"], true);
        assert_eq!(doc["data"]["default_timeout_ms"], 4_000);
    }

    #[test]
    fn legacy_per_collection_deletion_never_becomes_a_global_grant() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::from_u128(42);
        let old = serde_json::json!({
            "schema_version":1,
            "data":{"enabled":true, "catalog":{"create":true,
                "roots":{id.to_string():["outline","delete"]}},
                "allowed_request_ids":[id], "allowed_env_ids":[id]}
        });
        let path = mcp_config_path(dir.path());
        std::fs::write(&path, old.to_string()).unwrap();
        let cfg = load_mcp_config(dir.path()).unwrap();
        assert!(cfg.enabled);
        assert!(!cfg.allow_deletion);
        assert_eq!(cfg.allowed_request_ids, BTreeSet::from([id]));
        assert_eq!(cfg.allowed_env_ids, BTreeSet::from([id]));
        store_mcp_config(dir.path(), &cfg).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert!(saved["data"].get("catalog").is_none());
    }

    #[test]
    fn partial_file_keeps_the_other_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let raw = r#"{"schema_version":1,"data":{"enabled":true}}"#;
        std::fs::write(mcp_config_path(dir.path()), raw).unwrap();
        let cfg = load_mcp_config(dir.path()).unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.default_timeout_ms, 15_000);
        assert_eq!(cfg.max_response_bytes, 65_536);
        assert!(cfg.allowed_request_ids.is_empty());
    }

    #[test]
    fn future_schema_is_rejected_and_left_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = mcp_config_path(dir.path());
        let raw = r#"{"schema_version":99,"data":{"enabled":true}}"#;
        std::fs::write(&path, raw).unwrap();
        let err = load_mcp_config(dir.path()).unwrap_err();
        assert!(matches!(err, CoreError::ConfigCorrupt(ref m) if m.contains("unsupported schema")));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
    }

    #[test]
    fn environment_id_depends_only_on_the_name() {
        assert_eq!(environment_id("prod"), environment_id("prod"));
        assert_ne!(environment_id("prod"), environment_id("Prod"));
        assert_ne!(environment_id("prod"), environment_id("stage"));
    }
}
