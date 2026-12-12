//! Profile id and Agent IPC endpoint path shared by the app and the proxy.
//!
//! The id is the first 12 hex digits of UUID v5 (`NAMESPACE_URL`) over the
//! canonical `data_dir`. Unix uses the path bytes. Windows uses UTF-16LE.
//! Listener ownership stays in the desktop shell.

use std::path::{Path, PathBuf};

use uuid::Uuid;

/// `<data_dir>/agent_ipc.token`. Both sides read this path; only the endpoint
/// owner writes it.
pub fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join("agent_ipc.token")
}

/// First 12 hex chars of the profile UUID. Stable for a canonical data dir.
pub fn profile_id(data_dir: &Path) -> String {
    let id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        &name_bytes(&canonical_data_dir(data_dir)),
    );
    id.simple().to_string()[..12].to_string()
}

/// Where the running app listens for this profile.
pub fn agent_endpoint(data_dir: &Path) -> AgentEndpoint {
    #[cfg(unix)]
    {
        endpoint_with(
            data_dir,
            std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
            &std::env::temp_dir(),
            process_uid(),
        )
    }
    #[cfg(windows)]
    {
        endpoint_with(data_dir)
    }
}

/// Socket path on Unix, pipe name on Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEndpoint {
    pub profile_id: String,
    #[cfg(unix)]
    pub socket_path: PathBuf,
    #[cfg(windows)]
    pub pipe_name: String,
}

#[cfg(unix)]
pub fn endpoint_with(
    data_dir: &Path,
    runtime_dir: Option<&std::ffi::OsStr>,
    temp: &Path,
    uid: u32,
) -> AgentEndpoint {
    let profile_id = profile_id(data_dir);
    let file = format!("{profile_id}.sock");
    let socket_path = match runtime_dir {
        Some(dir) if !dir.is_empty() => {
            let candidate = Path::new(dir).join("handshaker").join(&file);
            if unix_path_fits(&candidate) {
                candidate
            } else {
                private_socket(temp, uid, &file)
            }
        }
        _ => private_socket(temp, uid, &file),
    };
    AgentEndpoint {
        profile_id,
        socket_path,
    }
}

#[cfg(windows)]
pub fn endpoint_with(data_dir: &Path) -> AgentEndpoint {
    let profile_id = profile_id(data_dir);
    let pipe_name = format!(r"\\.\pipe\handshaker-agent-{profile_id}");
    AgentEndpoint {
        profile_id,
        pipe_name,
    }
}

/// Effective uid of this process. Used for the private socket directory and
/// for the peer check. Linux reads `/proc/self`; other Unix creates a temp
/// file and reads its owner, which is the creating euid.
#[cfg(unix)]
pub fn process_uid() -> u32 {
    #[cfg(target_os = "linux")]
    if let Ok(meta) = std::fs::metadata("/proc/self") {
        use std::os::unix::fs::MetadataExt;
        return meta.uid();
    }
    let path = std::env::temp_dir().join(format!("handshaker-uid-{}", std::process::id()));
    let _ = std::fs::File::create(&path);
    let uid = std::fs::metadata(&path)
        .map(|meta| {
            use std::os::unix::fs::MetadataExt;
            meta.uid()
        })
        .unwrap_or(0);
    let _ = std::fs::remove_file(&path);
    uid
}

fn canonical_data_dir(data_dir: &Path) -> PathBuf {
    std::fs::canonicalize(data_dir).unwrap_or_else(|_| {
        std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf())
    })
}

#[cfg(unix)]
fn name_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(windows)]
fn name_bytes(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    let mut bytes = Vec::new();
    for unit in path.as_os_str().encode_wide() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

#[cfg(unix)]
fn private_socket(temp: &Path, uid: u32, file: &str) -> PathBuf {
    temp.join(format!("handshaker-{uid}")).join(file)
}

/// `sockaddr_un.sun_path` excluding the trailing NUL.
#[cfg(unix)]
fn sun_path_max() -> usize {
    if cfg!(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos"
    )) {
        103
    } else {
        107
    }
}

#[cfg(unix)]
fn unix_path_fits(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().len() <= sun_path_max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_id_is_twelve_hex_chars() {
        let id = profile_id(Path::new("/var/lib/handshaker/profile"));
        assert_eq!(id.len(), 12);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[cfg(unix)]
    #[test]
    fn unix_profile_id_matches_uuid_v5_of_the_path_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new("/var/lib/handshaker/profile");
        assert!(
            std::fs::metadata(path).is_err(),
            "golden path must not exist, or canonicalize would change the bytes"
        );
        let id = Uuid::new_v5(&Uuid::NAMESPACE_URL, path.as_os_str().as_bytes());
        assert_eq!(profile_id(path), &id.simple().to_string()[..12]);
        assert_eq!(profile_id(path), "cc793e4f74e3");
    }

    #[cfg(unix)]
    #[test]
    fn runtime_dir_is_used_when_the_socket_fits() {
        let data = Path::new("/var/lib/handshaker/profile");
        let ep = endpoint_with(
            data,
            Some(std::ffi::OsStr::new("/run/user/1000")),
            Path::new("/tmp"),
            7,
        );
        assert_eq!(
            ep.socket_path,
            PathBuf::from("/run/user/1000/handshaker/cc793e4f74e3.sock")
        );
    }

    #[cfg(unix)]
    #[test]
    fn missing_or_oversized_runtime_dir_uses_the_private_temp_socket() {
        let data = Path::new("/var/lib/handshaker/profile");
        let missing = endpoint_with(data, None, Path::new("/tmp"), 42);
        assert_eq!(
            missing.socket_path,
            PathBuf::from("/tmp/handshaker-42/cc793e4f74e3.sock")
        );
        let long = format!("/{}", "r".repeat(180));
        let oversized = endpoint_with(
            data,
            Some(std::ffi::OsStr::new(&long)),
            Path::new("/tmp"),
            42,
        );
        assert_eq!(oversized.socket_path, missing.socket_path);
    }

    #[cfg(windows)]
    #[test]
    fn windows_pipe_uses_the_profile_id() {
        let ep = endpoint_with(Path::new(r"C:\Users\me\Handshaker"));
        assert!(ep.pipe_name.starts_with(r"\\.\pipe\handshaker-agent-"));
        assert!(ep.pipe_name.ends_with(&ep.profile_id));
        assert_eq!(ep.profile_id.len(), 12);
    }
}
