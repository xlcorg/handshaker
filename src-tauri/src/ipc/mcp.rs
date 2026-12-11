//! Where the desktop app finds the `handshaker-mcp` sidecar.
//!
//! Release builds stage `src-tauri/binaries/handshaker-mcp-<target-triple>`
//! (`.exe` on Windows) and pass `tauri.release.conf.json` to `tauri build`.
//! Tauri strips that triple when it copies the file, so the installed binary
//! sits next to the app executable:
//!
//! - macOS: `Handshaker.app/Contents/MacOS/handshaker-mcp`
//! - Windows NSIS: `handshaker-mcp.exe` in the same directory as `Handshaker.exe`
//! - Linux: `handshaker-mcp` beside the app binary
//!
//! `tauri dev` and `cargo run` do not load the release overlay. Both binaries
//! then share the workspace `target/debug` directory, and the same sibling
//! lookup finds `target/debug/handshaker-mcp`.

use std::path::{Path, PathBuf};

const SIDECAR_STEM: &str = "handshaker-mcp";

/// `handshaker-mcp` next to the running executable.
///
/// A missing file is still returned; callers decide what to do when the
/// sidecar was not built.
pub fn mcp_binary_path() -> PathBuf {
    match std::env::current_exe() {
        Ok(exe) => mcp_binary_beside(&exe),
        Err(_) => PathBuf::from(sidecar_file_name(Path::new("handshaker"))),
    }
}

/// Sidecar path beside `current_exe`, with no target-triple suffix.
///
/// Windows needs the `.exe` suffix on the full path. `CreateProcess` does not
/// append `.exe` when the application name contains a directory.
pub fn mcp_binary_beside(current_exe: &Path) -> PathBuf {
    let dir = current_exe
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty());
    match dir {
        Some(dir) => dir.join(sidecar_file_name(current_exe)),
        None => PathBuf::from(sidecar_file_name(current_exe)),
    }
}

fn sidecar_file_name(current_exe: &Path) -> String {
    if windows_executable(current_exe) {
        format!("{SIDECAR_STEM}.exe")
    } else {
        SIDECAR_STEM.to_string()
    }
}

/// The running process is a Windows image, or `current_exe` already is.
///
/// The extension check lets tests on Unix assert the Windows file name by
/// passing a path that ends in `.exe`.
fn windows_executable(current_exe: &Path) -> bool {
    if cfg!(windows) {
        return true;
    }
    current_exe
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_name(path: &Path) -> String {
        path.file_name().unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn unix_bundle_sibling_drops_the_target_triple() {
        let exe = Path::new("/Applications/Handshaker.app/Contents/MacOS/handshaker");
        let got = mcp_binary_beside(exe);
        assert_eq!(got.parent(), exe.parent());
        assert_eq!(file_name(&got), "handshaker-mcp");
        assert!(!file_name(&got).contains("apple-darwin"));
    }

    #[test]
    fn linux_bundle_sibling_has_no_suffix() {
        let exe = Path::new("/opt/handshaker/handshaker");
        assert_eq!(
            mcp_binary_beside(exe),
            PathBuf::from("/opt/handshaker/handshaker-mcp")
        );
    }

    #[test]
    fn dev_debug_sibling_on_unix() {
        let exe = Path::new("target/debug/handshaker");
        assert_eq!(
            mcp_binary_beside(exe),
            PathBuf::from("target/debug/handshaker-mcp")
        );
    }

    #[test]
    fn windows_bundle_sibling_keeps_the_exe_suffix() {
        // Forward slashes so `Path` splits this the same way on Unix CI.
        let exe = Path::new("C:/Program Files/Handshaker/Handshaker.exe");
        let got = mcp_binary_beside(exe);
        assert_eq!(got.parent(), exe.parent());
        assert_eq!(file_name(&got), "handshaker-mcp.exe");
        assert!(!file_name(&got).contains("pc-windows"));
    }

    #[test]
    fn windows_exe_suffix_is_case_insensitive() {
        let exe = Path::new("C:/Handshaker/Handshaker.EXE");
        assert_eq!(file_name(&mcp_binary_beside(exe)), "handshaker-mcp.exe");
    }

    #[test]
    fn dev_debug_sibling_on_windows() {
        let exe = Path::new("target/debug/handshaker.exe");
        assert_eq!(
            mcp_binary_beside(exe),
            PathBuf::from("target/debug/handshaker-mcp.exe")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_current_exe_without_extension_still_uses_exe() {
        let exe = Path::new(r"C:\Program Files\Handshaker\handshaker");
        let got = mcp_binary_beside(exe);
        assert_eq!(got.parent(), exe.parent());
        assert_eq!(file_name(&got), "handshaker-mcp.exe");
    }

    #[test]
    fn mcp_binary_path_is_the_sibling_of_this_process() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(mcp_binary_path(), mcp_binary_beside(&exe));
    }
}
