//! IPC DTOs for the import/export bundle commands.

use handshaker_core::bundle::{PostmanImport, PostmanKind};
use serde::{Deserialize, Serialize};
use specta::Type;

/// Result of inspecting an export file before applying it (no mutation).
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ImportSummaryIpc {
    pub collections_total: u32,
    pub collections_existing: u32,
    pub environments_total: u32,
    pub environments_existing: u32,
    pub fingerprint: String,
    pub postman: Vec<PostmanImportIpc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum PostmanKindIpc {
    Collection,
    Environment,
    Globals,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct PostmanImportIpc {
    pub kind: PostmanKindIpc,
    pub existing: bool,
    pub skipped_everything: bool,
    pub name: String,
    pub requests: u32,
    pub grpc_requests: u32,
    pub review_requests: u32,
    pub variables: u32,
    pub skipped_variables: u32,
    pub skipped_method: u32,
    pub skipped_body: u32,
    pub skipped_auth: u32,
    pub skipped_invalid: u32,
    pub has_scripts: bool,
}

impl PostmanImportIpc {
    pub fn new(entry: PostmanImport, existing: bool) -> Self {
        Self {
            existing,
            skipped_everything: entry.skipped_everything(),
            kind: match entry.kind {
                PostmanKind::Collection => PostmanKindIpc::Collection,
                PostmanKind::Environment => PostmanKindIpc::Environment,
                PostmanKind::Globals => PostmanKindIpc::Globals,
            },
            name: entry.name,
            requests: entry.requests,
            grpc_requests: entry.grpc_requests,
            review_requests: entry.review_requests,
            variables: entry.variables,
            skipped_variables: entry.skipped_variables,
            skipped_method: entry.skipped_method,
            skipped_body: entry.skipped_body,
            skipped_auth: entry.skipped_auth,
            skipped_invalid: entry.skipped_invalid,
            has_scripts: entry.has_scripts,
        }
    }
}

/// Result of applying an import (merge).
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ImportResultIpc {
    pub collections_added: u32,
    pub collections_updated: u32,
    pub environments_added: u32,
    pub environments_updated: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_distinguishes_empty_sources_from_completely_skipped_ones() {
        let empty = PostmanImport::default();
        let skipped = PostmanImport {
            skipped_method: 1,
            ..Default::default()
        };
        assert!(!PostmanImportIpc::new(empty, false).skipped_everything);
        assert!(PostmanImportIpc::new(skipped, false).skipped_everything);
    }
}
