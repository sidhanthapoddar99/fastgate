//! The program in this one's place now, which an update replaces. A process that runs for long,
//! such as the live view, can outlive its file: another update may have put a newer program at
//! its place since it started.

use crate::install::{answer, not_placed};
use fastgate_base::own_program::Own;
use std::path::{Path, PathBuf};

/// The program an update replaces, and the version it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub program: PathBuf,
    /// The version of the program at `program`.
    pub have: String,
    /// The file of this process was replaced since it started, and `have` is the version of the
    /// file at its place now.
    pub replaced: bool,
}

/// The program at this one's place. `have` is this process's version. When its file was replaced
/// since it started, the file at its place must answer `--version` as a fastgate, and its version
/// is the one there; else no update may write there, and the answer is to restart.
pub fn placed(own: Own, have: &str) -> fastgate_diag::Result<Placed> {
    let Own { path, replaced } = own;
    let have = match replaced {
        false => have.to_owned(),
        true => version_of(&path).ok_or_else(|| {
            not_placed(format!(
                "fastgate at {} was replaced since this one started; restart it",
                path.display()
            ))
        })?,
    };
    Ok(Placed {
        program: path,
        have,
        replaced,
    })
}

/// The version the fastgate at `program` says it is; `None` when it is not one or does not start.
pub fn version_of(program: &Path) -> Option<String> {
    let said = answer(program).ok()?;
    let version = said.strip_prefix("fastgate ")?;
    fastgate_base::version::parse_semver(version).map(|_| version.to_owned())
}

#[cfg(all(test, unix))]
mod tests;
