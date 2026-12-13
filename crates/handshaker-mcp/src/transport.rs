//! Authenticate the open handle before disclosing the per-launch token.
use std::{io, path::Path};

use handshaker_core::{
    agent::{
        endpoint::{agent_endpoint, token_path, AgentEndpoint},
        frame::{write_frame, Framer, CATALOG_PROTOCOL, MAX_FRAME_BYTES, PROTOCOL},
    },
    agent_wire::{ClientFrame, ClientInfo, Hello, ServerFrame, WireError, WireErrorCode as Code},
};

use crate::client::{error, lost};

#[cfg(unix)]
type Stream = tokio::net::UnixStream;
#[cfg(windows)]
type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

fn unauthorized() -> WireError {
    error(
        Code::Unauthorized,
        "Cannot verify the Handshaker endpoint or launch token.",
    )
}

fn unavailable(err: io::Error) -> WireError {
    match err.kind() {
        io::ErrorKind::PermissionDenied => unauthorized(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => error(
            Code::AppNotRunning,
            "Open Handshaker with this profile and try again.",
        ),
        _ => lost(false),
    }
}

#[cfg(unix)]
async fn open(endpoint: AgentEndpoint) -> Result<Stream, WireError> {
    let stream = Stream::connect(endpoint.socket_path)
        .await
        .map_err(unavailable)?;
    let peer = stream.peer_cred().map_err(|_| unauthorized())?;
    if peer.uid() != handshaker_core::agent::endpoint::process_uid() {
        return Err(unauthorized());
    }
    Ok(stream)
}

#[cfg(windows)]
async fn open(endpoint: AgentEndpoint) -> Result<Stream, WireError> {
    use handshaker_agent_ipc_win::{connect_verified, IpcWinError};
    connect_verified(endpoint.pipe_name)
        .await
        .map(|pipe| pipe.into_inner())
        .map_err(|err| match err {
            IpcWinError::Io(err) => unavailable(err),
            _ => unauthorized(),
        })
}

pub(crate) async fn connect(
    dir: &Path,
    client: &ClientInfo,
) -> Result<(Stream, Framer, u32), WireError> {
    match handshake(dir, client, CATALOG_PROTOCOL).await {
        Err(err) if err.code == Code::ProtocolMismatch => tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handshake(dir, client, PROTOCOL),
        )
        .await
        .unwrap_or_else(|_| Err(err.clone()))
        .map_err(|_| err),
        other => other,
    }
}
async fn handshake(
    dir: &Path,
    client: &ClientInfo,
    protocol: u32,
) -> Result<(Stream, Framer, u32), WireError> {
    let mut stream = open(agent_endpoint(dir)).await?;
    let token = tokio::fs::read_to_string(token_path(dir))
        .await
        .map_err(|_| unauthorized())?;
    if token.is_empty() {
        return Err(unauthorized());
    }
    let hello = ClientFrame::Hello(Hello {
        protocol,
        client: client.clone(),
        token,
        mcp_pid: std::process::id(),
        mcp_version: env!("CARGO_PKG_VERSION").into(),
    });
    write_frame(&mut stream, &hello)
        .await
        .map_err(|_| lost(false))?;
    let mut framer = Framer::new();
    match framer.next_frame(&mut stream, MAX_FRAME_BYTES).await {
        Ok(Some(ServerFrame::Welcome(w))) if w.protocol == protocol => {
            Ok((stream, framer, protocol))
        }
        Ok(Some(ServerFrame::Rejected(rejection))) => Err(rejection.error),
        Ok(Some(_)) => Err(error(
            Code::ProtocolMismatch,
            "Unexpected Handshaker handshake.",
        )),
        _ => Err(lost(false)),
    }
}
