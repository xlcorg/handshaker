use std::path::{Path, PathBuf};

fn main() {
    // tauri-build 2.6.2 copies an `externalBin` onto OUT_DIR's third parent.
    // Cargo's layout is `target/<profile>/build/<pkg>/<hash>/out`, so that
    // parent is the `build` directory and the macOS/Linux sidecar path is
    // `build/handshaker-mcp` — the same directory Cargo uses for this crate's
    // sibling. `remove_file` panics on a directory. The bundler reads
    // `src-tauri/binaries/` itself; clearing the stale directory lets the
    // compile finish. Windows keeps `.exe` on the copied name, so it does
    // not collide, and the old `build/<pkg>-<hash>/out` layout is left alone
    // because its third parent is not named `build`.
    if release_overlay_bundles_sidecar() {
        clear_colliding_sidecar_dest();
    }
    tauri_build::build();
}

fn release_overlay_bundles_sidecar() -> bool {
    std::env::var("TAURI_CONFIG")
        .ok()
        .is_some_and(|raw| raw.contains("\"externalBin\""))
}

fn clear_colliding_sidecar_dest() {
    let Ok(out_dir) = std::env::var("OUT_DIR") else {
        return;
    };
    let Some(buggy_target_dir) = PathBuf::from(out_dir)
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .map(Path::to_path_buf)
    else {
        return;
    };
    if buggy_target_dir.file_name().and_then(|name| name.to_str()) != Some("build") {
        return;
    }
    let dest = buggy_target_dir.join("handshaker-mcp");
    if dest.is_dir() {
        std::fs::remove_dir_all(&dest).unwrap_or_else(|err| {
            panic!(
                "tauri-build would copy the handshaker-mcp sidecar onto {}, which is a directory ({err})",
                dest.display()
            );
        });
    }
}
