//! Read-only stdio MCP server for Handshaker.
//!
//! An agent lists and calls saved gRPC and HTTP requests that `mcp_config.json`
//! allows. The process reloads that file and the stores on every tool call, and
//! it never writes collections, environments, history, contracts, or the config.

mod output;
mod paths;
mod redact;
mod server;
mod snapshot;

pub use paths::{default_data_dir, fingerprint, parse_args, Args, CliError};
pub use server::HandshakerServer;
