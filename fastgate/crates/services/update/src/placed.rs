//! The program in this one's place now, which an update replaces. A process that runs for long,
//! such as the live view, can outlive its file: another update may have put a newer program at
//! its place since it started.

use crate::install::not_placed;
use fastgate_base::launch;
use fastgate_base::own_program::Own;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long a program may take to say its version, and how much it may say. The live view waits
/// for the answer, so one that hangs must not hold it.
const SAYS_WITHIN: Duration = Duration::from_secs(3);
const SAYS_AT_MOST: u64 = 256;

/// The program an update replaces, and the version it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub program: PathBuf,
    /// The version of the program at `program`.
    pub have: String,
    /// Another file than this process's own is at its place now: the system said so, or the file
    /// there says another version.
    pub replaced: bool,
}

/// The program at this one's place. `have` is this process's version. The file there is always
/// started once with `--version` and must answer as a fastgate, because not every system marks a
/// running program whose file was replaced: macOS names the same path after another file took its
/// place. Its version is the one there; with none, no update may write there.
pub fn placed(own: Own, have: &str) -> fastgate_diag::Result<Placed> {
    let Own { path, replaced } = own;
    let Some(there) = version_of(&path) else {
        let cause = match replaced {
            true => format!(
                "fastgate at {} was replaced since this one started; restart it",
                path.display()
            ),
            false => format!(
                "the program at {} does not answer as a fastgate, so nothing was written",
                path.display()
            ),
        };
        return Err(not_placed(cause));
    };
    Ok(Placed {
        program: path,
        replaced: replaced || there != have,
        have: there,
    })
}

/// The version the fastgate at `program` says it is; `None` when it is not one, does not start or
/// does not answer in time.
pub fn version_of(program: &Path) -> Option<String> {
    let mut asked = Command::new(program);
    asked.arg("--version");
    asked.stdin(Stdio::null()).stderr(Stdio::null());
    let (status, said) = launch::bounded(&mut asked, SAYS_AT_MOST, SAYS_WITHIN).ok()?;
    let said = String::from_utf8(said).ok().filter(|_| status.success())?;
    let version = said.trim_end().strip_prefix("fastgate ")?;
    fastgate_base::version::parse_semver(version).map(|_| version.to_owned())
}

#[cfg(all(test, unix))]
mod tests;
