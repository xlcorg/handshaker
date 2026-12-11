use std::ffi::OsStr;
use std::path::Path;

use crate::IpcWinError;

/// Connected server end. Never constructed off Windows.
#[derive(Debug)]
pub struct AgentPipeServer {
    _private: (),
}

/// Connected client end, returned only after the owner SID matches.
/// Never constructed off Windows, and never written to by this crate.
#[derive(Debug)]
pub struct AgentPipeClient {
    _private: (),
}

/// Create one pipe instance. `first_instance` is `first_pipe_instance` and is
/// true only for the first instance of a profile endpoint.
pub fn create_pipe_server(
    _name: impl AsRef<OsStr>,
    _first_instance: bool,
) -> Result<AgentPipeServer, IpcWinError> {
    Err(IpcWinError::Unsupported)
}

/// Open the pipe and compare its owner SID to the current user **before**
/// any token byte is written. A mismatch or a failed read closes the handle
/// and returns an error.
pub async fn connect_verified(_name: impl AsRef<OsStr>) -> Result<AgentPipeClient, IpcWinError> {
    Err(IpcWinError::Unsupported)
}

/// Create the token file with a user-only DACL from the start, then replace
/// `path` atomically. Off Windows this creates nothing.
pub fn write_private_token_file(_path: &Path, _token: &[u8]) -> Result<(), IpcWinError> {
    Err(IpcWinError::Unsupported)
}
