//! Stdio MCP proxy for a running Handshaker profile.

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
        let server = HandshakerServer::production(args.data_dir);
        let running = match server.serve(stdio()).await {
            // A standalone discovery probe is complete before initialization.
            Err(rmcp::service::ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
            other => other?,
        };
        running.waiting().await?;
        Ok(())
    })
}

const HELP: &str = "\
handshaker-mcp - MCP stdio proxy for a running Handshaker profile

Usage:
  handshaker-mcp [--data-dir <path>]

Options:
  --data-dir <path>  Profile directory. Defaults to the platform app data
                     directory for dev.handshaker.app.
  -h, --help         Show this help.
";
