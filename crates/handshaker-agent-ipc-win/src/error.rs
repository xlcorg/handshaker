use std::fmt;

/// Failure from the Windows pipe or token-file helpers.
#[derive(Debug)]
pub enum IpcWinError {
    /// This process is not running on Windows.
    Unsupported,
    /// The pipe owner's SID is not the current user's SID. The handle is already closed.
    OwnerMismatch,
    /// The owner SID could not be read. The handle is already closed.
    OwnerUnreadable,
    Io(std::io::Error),
}

impl fmt::Display for IpcWinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IpcWinError::Unsupported => write!(f, "agent IPC pipes are only available on Windows"),
            IpcWinError::OwnerMismatch => write!(f, "named pipe owner is not the current user"),
            IpcWinError::OwnerUnreadable => write!(f, "named pipe owner SID could not be read"),
            IpcWinError::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for IpcWinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IpcWinError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for IpcWinError {
    fn from(err: std::io::Error) -> Self {
        IpcWinError::Io(err)
    }
}
