//! `handshaker-mcp` — stdio MCP server. Reads Handshaker's data directory and
//! does not write it.

use std::process::ExitCode;

use handshaker_mcp::{parse_args, CliError, HandshakerServer};
use rmcp::transport::stdio;
use rmcp::ServiceExt;

fn main() -> ExitCode {
    match parse_args(std::env::args().skip(1)) {
        Ok(args) => {
            if let Err(err) = serve(args) {
                eprintln!("handshaker-mcp: {err}");
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(CliError::Help) => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        Err(CliError::Message(message)) => {
            eprintln!("handshaker-mcp: {message}");
            eprint!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn serve(args: handshaker_mcp::Args) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let server = HandshakerServer::production(args.data_dir, args.bundle);
        let running = server.serve(stdio()).await?;
        running.waiting().await?;
        Ok(())
    })
}

const HELP: &str = "\
handshaker-mcp — read-only MCP server for saved Handshaker requests

Usage:
  handshaker-mcp [--data-dir <path>] [--bundle <path>]

Options:
  --data-dir <path>  Handshaker data directory. Defaults to the platform
                     app data directory for dev.handshaker.app.
  --bundle <path>    Read collections and environments from a
                     handshaker-export file. mcp_config.json and history
                     still come from --data-dir. Nothing is written.
  -h, --help         Show this help.
";
