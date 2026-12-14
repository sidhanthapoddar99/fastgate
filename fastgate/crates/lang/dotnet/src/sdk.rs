//! Where the .NET SDK is installed.

use fastgate_base::executable::{candidates, is_executable};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The program `dotnet` that the target's `PATH` finds, and the folder of SDKs and runtimes it
/// lies in. A program that only starts another one has no such folder beside it.
pub(crate) fn installed(
    cwd: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<(PathBuf, PathBuf)> {
    let search = env("PATH").unwrap_or_default();
    let found = candidates(cwd, OsStr::new(&search), "dotnet").find(|path| is_executable(path))?;
    let program = fastgate_base::path::canonical(found).ok()?;
    let root = program.parent()?.to_owned();
    root.join("sdk").is_dir().then_some((program, root))
}
