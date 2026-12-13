//! MCP stdio adapter to the running Handshaker application's Agent IPC service.
mod client;
mod output;
mod paths;
mod server;
mod transport;

pub use paths::{default_data_dir, parse_args, Args, CliError};
pub use server::HandshakerServer;
