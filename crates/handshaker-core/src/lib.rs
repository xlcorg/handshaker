//! handshaker-core — OS-independent core.
//!
//! Modules grow plan-by-plan: error (plan 1), grpc/* (plans 2-3), env+resolver (plan 4),
//! auth (plan 5), collections (plan 6).

pub mod agent;
pub mod catalog;
pub mod agent_wire;
pub mod auth;
pub mod base64;
pub mod bundle;
pub mod collections;
pub mod env;
pub mod error;
pub mod grpc;
pub mod history;
pub mod http;
pub mod mcp;
pub mod persist;
pub mod send;
#[cfg(test)]
mod send_overrides;
pub mod stream;
pub mod ui_state;
pub mod var_tables;
pub mod vars;

pub use error::CoreError;
pub use grpc::GrpcTarget;
pub use grpc::UnaryOutcome;
pub use grpc::{build_request_skeleton, invoke_unary};
