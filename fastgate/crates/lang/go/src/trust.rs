//! Whether Go's saved test results may answer in this checkout.
//!
//! Go keys a file that a test opened by its name, size and modification time, and it reads those
//! only after the test ended. So it gives a stale pass in two cases, and this module finds both
//! from the same list of files, before and after the run:
//!
//! - A file changed while the tests ran. The pass is of the old content, saved under the new time.
//! - A file changed and kept its size and modification time, as `cp -p` and `touch -r` leave it.
//!   A changed status time calls for another read, because chmod alone changes that time.
//!
//! After either, the results saved before are never asked for again: every later run carries a new
//! `-skip` pattern that no test can match, and Go keys each result by that pattern.

mod files;

use crate::lists::Lists;
use fastgate_base::fs::{atomic, flock};
use fastgate_base::{hex, time::unique};
use fastgate_workspace::git::Repo;
use files::Files;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The folder inside Go's build cache that says which results of each module to leave alone. It
/// lives there so it goes when the results go.
const FOLDER: &str = "fastgate";
/// Holds the pattern's word since the last change that Go could not see.
const MARK: &str = "mark";
/// A run that goes on, or was killed, with the state of the files when it started in its name.
const OPEN: &str = "open-";

/// One run that lets Go answer from its saved results.
pub(crate) struct Trust {
    cache: PathBuf,
    folder: PathBuf,
    root: PathBuf,
    before: Files,
    word: String,
    open: PathBuf,
    _lock: flock::FileLock,
}

impl Trust {
    /// Reads the module's files before a run in `cwd` over `packages`. An error means that Go's
    /// saved results cannot be trusted, so the run must not ask for them. With `forget`, a file
    /// that Go keys by its size and time changed in a way it may not see, so every result saved
    /// before is left alone from now on.
    pub(crate) fn start(
        cache: &Path,
        cwd: &Path,
        packages: &[String],
        forget: bool,
    ) -> Result<Self, String> {
        let root = scope(cwd, packages)?;
        let key = Sha256::digest(root.as_os_str().as_encoded_bytes());
        let folder = cache.join(FOLDER).join(&hex::encode(key)[..16]);
        std::fs::create_dir_all(&folder).map_err(|why| at(&folder, &why))?;
        // Publish a new baseline only after retiring the answers it supersedes. Another
        // run may start here at the same time, but the tests never hold this lock.
        let _guard = guard(&folder)?;
        let old = Files::load(&folder);
        let before = Files::read(&root, old.as_ref())?;
        let state = before.digest();
        settle_left(&folder, &state)?;
        if forget || old.is_none() || before.hidden {
            mark(&folder)?;
        }
        before.keep(&folder, old.as_ref())?;
        let (open, lock) = open(&folder, &state)?;
        let path = folder.join(MARK);
        let mark = std::fs::read_to_string(&path).map_err(|why| at(&path, &why))?;
        Ok(Self {
            word: hex::encode(Sha256::digest(mark))[..16].to_owned(),
            cache: cache.to_owned(),
            folder,
            root,
            before,
            open,
            _lock: lock,
        })
    }

    /// Go's lists of opened files that this checkout keeps.
    pub(crate) fn lists(&self) -> Lists {
        Lists::take(&self.cache, &self.folder)
    }

    /// The flag that keeps Go from results saved before the last change it could not see. A `:` is
    /// in no test's name, so the pattern skips nothing.
    pub(crate) fn skip(&self) -> String {
        format!("-skip=^fastgate:{}$", self.word)
    }

    /// Reads the files again after the run. When one changed and Go `saved` results meanwhile, the
    /// next run leaves them alone, and this names the file.
    pub(crate) fn finish(self, saved: bool) -> Result<Option<String>, String> {
        let changed = if saved {
            let after = Files::read(&self.root, Some(&self.before))?;
            self.before.changed(&after)
        } else {
            None
        };
        let _guard = guard(&self.folder)?;
        if changed.is_some() {
            mark(&self.folder)?;
        }
        // A file that stays only makes a later run look again.
        let _ = std::fs::remove_file(&self.open);
        Ok(changed)
    }
}

fn guard(folder: &Path) -> Result<flock::FileLock, String> {
    let path = folder.join("lock");
    flock::open_lock_file_nonblocking(&path)
        .and_then(flock::FileLock::exclusive)
        .map_err(|why| at(&path, &why))
}

/// The folder whose files the tests can open and Go checks again: the module's, or the whole
/// checkout when a pattern can name another module's packages.
fn scope(cwd: &Path, packages: &[String]) -> Result<PathBuf, String> {
    let inside = |pattern: &String| {
        (pattern == "." || pattern.starts_with("./"))
            && !pattern.split('/').any(|part| part == "..")
    };
    let module = cwd.ancestors().find(|dir| dir.join("go.mod").is_file());
    match module {
        Some(module) if packages.iter().all(inside) => Ok(module.to_owned()),
        _ => Ok(Repo::open_kept(cwd).map_err(|fault| fault.cause)?.top),
    }
}

/// A killed run may have saved results without checking its inputs afterwards. A live
/// neighbour keeps its file, and only a change since it started retires its answers.
fn settle_left(folder: &Path, state: &str) -> Result<(), String> {
    let entries = std::fs::read_dir(folder).map_err(|why| at(folder, &why))?;
    for entry in entries {
        let entry = entry.map_err(|why| at(folder, &why))?;
        let name = entry.file_name();
        let Some(started) = name.to_str().and_then(|name| name.strip_prefix(OPEN)) else {
            continue;
        };
        let held = flock::held(&entry.path());
        if held != Some(true) || !started.starts_with(state) {
            mark(folder)?;
        }
        if held == Some(false) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Makes this run's file, held for as long as the run goes on.
fn open(folder: &Path, state: &str) -> Result<(PathBuf, flock::FileLock), String> {
    let path = folder.join(format!("{OPEN}{state}-{}", unique()));
    let file = flock::open_lock_file(&path).map_err(|why| at(&path, &why))?;
    let lock = flock::FileLock::past_looks(file)
        .map_err(|why| format!("{} could not be locked: {why}", path.display()))?;
    Ok((path, lock))
}

fn mark(folder: &Path) -> Result<(), String> {
    atomic::write(&folder.join(MARK), unique().as_bytes())
        .map(drop)
        .map_err(|fault| fault.cause)
}

fn at(path: &Path, why: &std::io::Error) -> String {
    format!("{} could not be read or written: {why}", path.display())
}

#[cfg(test)]
mod tests;
