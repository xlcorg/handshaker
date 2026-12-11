//! CLI and the platform data directory Tauri uses for `dev.handshaker.app`.

use std::path::{Path, PathBuf};

/// Identifier of the desktop app. Tauri joins this as a single directory name
/// under the platform data dir (`app_data_dir`).
const APP_IDENTIFIER: &str = "dev.handshaker.app";

/// Parsed command line. `data_dir` is always set; the default is
/// [`default_data_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub data_dir: PathBuf,
    pub bundle: Option<PathBuf>,
}

#[derive(Debug)]
pub enum CliError {
    Help,
    Message(String),
}

/// Handshaker's `app_data_dir` for `dev.handshaker.app`.
///
/// Matches Tauri's desktop resolver: `dirs::data_dir().join(identifier)`.
pub fn default_data_dir() -> PathBuf {
    data_base().join(APP_IDENTIFIER)
}

fn data_base() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        return std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"));
    }
    #[cfg(target_os = "macos")]
    {
        return home_dir().join("Library").join("Application Support");
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(xdg);
        }
        home_dir().join(".local").join("share")
    }
}

fn home_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let var = "USERPROFILE";
    #[cfg(not(target_os = "windows"))]
    let var = "HOME";
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Parse `--data-dir` and `--bundle`. A missing `--data-dir` uses
/// [`default_data_dir`].
pub fn parse_args<I, S>(args: I) -> Result<Args, CliError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut data_dir = None;
    let mut bundle = None;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_ref() {
            "--help" | "-h" => return Err(CliError::Help),
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_value(&mut it, "--data-dir")?));
            }
            "--bundle" => {
                bundle = Some(PathBuf::from(next_value(&mut it, "--bundle")?));
            }
            other => {
                return Err(CliError::Message(format!("unexpected argument `{other}`")));
            }
        }
    }
    Ok(Args {
        data_dir: data_dir.unwrap_or_else(default_data_dir),
        bundle,
    })
}

fn next_value<I, S>(it: &mut I, flag: &str) -> Result<String, CliError>
where
    I: Iterator<Item = S>,
    S: AsRef<str>,
{
    match it.next() {
        Some(value) if !value.as_ref().is_empty() && !value.as_ref().starts_with('-') => {
            Ok(value.as_ref().to_string())
        }
        _ => Err(CliError::Message(format!("{flag} needs a path"))),
    }
}

/// Relative path of every file under `dir`, with its bytes, sorted.
/// Tests use this to prove a tool call did not write.
pub fn fingerprint(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    if dir.exists() {
        walk(dir, dir, &mut out);
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    let mut entries: Vec<_> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect(),
        Err(_) => return,
    };
    entries.sort();
    for path in entries {
        if path.is_dir() {
            walk(&path, root, out);
        } else if let Ok(bytes) = std::fs::read(&path) {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            out.push((rel, bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_data_dir_ends_with_the_app_identifier() {
        let dir = default_data_dir();
        assert_eq!(
            dir.file_name().and_then(|name| name.to_str()),
            Some(APP_IDENTIFIER)
        );
    }

    #[test]
    fn flags_parse_and_unknown_flags_fail() {
        let args = parse_args(["--data-dir", "/tmp/hs", "--bundle", "/tmp/bundle.json"]).unwrap();
        assert_eq!(args.data_dir, PathBuf::from("/tmp/hs"));
        assert_eq!(args.bundle, Some(PathBuf::from("/tmp/bundle.json")));

        assert!(matches!(parse_args(["--help"]), Err(CliError::Help)));
        assert!(matches!(
            parse_args(["--data-dir"]),
            Err(CliError::Message(_))
        ));
        assert!(matches!(parse_args(["--nope"]), Err(CliError::Message(_))));
    }

    #[test]
    fn omitted_data_dir_uses_the_platform_default() {
        let args = parse_args(std::iter::empty::<&str>()).unwrap();
        assert_eq!(args.data_dir, default_data_dir());
        assert!(args.bundle.is_none());
    }
}
