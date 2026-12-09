//! Path settings shared by Cargo callers.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Cargo treats an empty CARGO_HOME as unset and resolves a relative value from its cwd.
pub fn home(cwd: &Path, cargo_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    cargo_home
        .filter(|path| !path.is_empty())
        .map(|path| cwd.join(path))
        .or_else(|| home.map(|path| cwd.join(path).join(".cargo")))
}
