//! Safe API around the Win32 named pipe used by Handshaker Agent IPC.
//!
//! `handshaker-core` and `handshaker-mcp` stay `unsafe_code = "forbid"`. On
//! non-Windows targets every call returns [`IpcWinError::Unsupported`] and
//! touches nothing.

mod error;

pub use error::IpcWinError;

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(not(windows))]
#[path = "stub.rs"]
mod platform;

pub use platform::*;

#[cfg(all(test, not(windows)))]
mod tests {
    use std::path::Path;

    use super::*;

    #[tokio::test]
    async fn non_windows_calls_fail_before_any_io() {
        let missing = Path::new("/tmp/handshaker-agent-ipc-win-should-not-exist");
        let _ = std::fs::remove_file(missing);
        assert!(matches!(
            create_pipe_server(r"\\.\pipe\handshaker-test", true),
            Err(IpcWinError::Unsupported)
        ));
        assert!(matches!(
            create_pipe_server(r"\\.\pipe\handshaker-test", false),
            Err(IpcWinError::Unsupported)
        ));
        let err = connect_verified(r"\\.\pipe\handshaker-test").await;
        assert!(matches!(err, Err(IpcWinError::Unsupported)));
        assert!(matches!(
            write_private_token_file(missing, b"token"),
            Err(IpcWinError::Unsupported)
        ));
        assert!(!missing.exists());
    }
}
