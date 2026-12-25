//! Where `disc` keeps its own files, following the XDG Base Directory Specification.

use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::tools::Tools;

fn home() -> Result<PathBuf> {
    std::env::home_dir().context("couldn't find your home folder")
}

/// The folder a variable names, or the default for it. The specification says to ignore
/// relative paths.
fn base(value: Option<OsString>, default: PathBuf) -> PathBuf {
    value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or(default)
}

pub fn movies() -> Result<PathBuf> {
    Ok(home()?.join("Movies"))
}

/// Answers to remember, with a folder for each title: `~/.local/state/disc`.
pub fn answers() -> Result<PathBuf> {
    let default = home()?.join(".local/state");
    Ok(base(std::env::var_os("XDG_STATE_HOME"), default).join("disc"))
}

/// Rips and ISOs on their way to the NAS, which can all be made again: `~/.cache/disc`.
pub fn work() -> Result<PathBuf> {
    let default = home()?.join(".cache");
    Ok(base(std::env::var_os("XDG_CACHE_HOME"), default).join("disc"))
}

pub fn tools() -> Result<Tools> {
    Tools::unpack(&work()?.join("tools"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absolute_paths_count() {
        let folder = |value: Option<&str>| base(value.map(OsString::from), "/default".into());
        assert_eq!(folder(None), PathBuf::from("/default"));
        assert_eq!(folder(Some("")), PathBuf::from("/default"));
        assert_eq!(folder(Some("cache")), PathBuf::from("/default"));
        assert_eq!(folder(Some("/cache")), PathBuf::from("/cache"));
    }
}
