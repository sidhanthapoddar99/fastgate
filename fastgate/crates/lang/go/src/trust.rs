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
/// An empty file says a run of this module once found both kinds of package.
const MIXED: &str = "mixed";
/// A run that goes on, or was killed, with the state of the files when it started in its name.
const OPEN: &str = "open-";

/// One run that lets Go answer from its saved results.
pub(crate) struct Trust {
    cache: PathBuf,
    /// Worktrees share the module key until one has inputs Go cannot distinguish.
    folder: PathBuf,
    /// File stamps, in-flight runs and lists of opened files belong to one worktree.
    local: PathBuf,
    first: bool,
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
        let repo = Repo::open_kept(&root).map_err(|fault| fault.cause)?;
        let local = place(cache, &root, "")?;
        let known = local.join("lock").is_file();
        // Publish a new baseline only after retiring the answers it supersedes. Another
        // run may start here at the same time, but the tests never hold this lock.
        let _guard = guard(&local)?;
        let old = Files::load(&local);
        let before = Files::read(&root, &repo, old.as_ref())?;
        let state = before.digest();
        let mut folder = answers(cache, &repo, &local)?;
        settle_left(&local, &folder, &state)?;
        if forget || before.hidden || (known && old.is_none()) {
            folder = local.clone();
            mark(&folder)?;
        }
        let mark = current(&folder)?;
        before.keep(&local, old.as_ref())?;
        let (open, lock) = open(&local, &state)?;
        Ok(Self {
            word: hex::encode(Sha256::digest(mark))[..16].to_owned(),
            cache: cache.to_owned(),
            folder,
            local,
            first: !known,
            root,
            before,
            open,
            _lock: lock,
        })
    }

    /// A new checkout borrows only the order of work. Never open the marker or
    /// follow a link in its place. A missing or stale hint can only cost time.
    pub(crate) fn lists(&self) -> Lists {
        let mut lists = Lists::take(&self.cache, &self.local);
        if self.first {
            lists.mixed |= self
                .folder
                .join(MIXED)
                .symlink_metadata()
                .is_ok_and(|file| file.is_file() && file.len() == 0);
        }
        lists
    }

    pub(crate) fn note_mixed(&self) {
        let _ = std::fs::File::create_new(self.folder.join(MIXED));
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
            let repo = Repo::open_kept(&self.root).map_err(|fault| fault.cause)?;
            let after = Files::read(&self.root, &repo, Some(&self.before))?;
            self.before.changed(&after)
        } else {
            None
        };
        let _guard = guard(&self.local)?;
        if changed.is_some() {
            mark(&self.folder)?;
        }
        // A file that stays only makes a later run look again.
        let _ = std::fs::remove_file(&self.open);
        Ok(changed)
    }
}

/// A backdated replacement can differ between checkouts under the same Go key. Once
/// that happens, keep that checkout's answers separate even after its next source edit.
fn answers(cache: &Path, repo: &Repo, local: &Path) -> Result<PathBuf, String> {
    let path = local.join(MARK);
    if path.try_exists().map_err(|why| at(&path, &why))? {
        return Ok(local.to_owned());
    }
    let common = repo.common_dir().map_err(|fault| fault.cause)?;
    place(cache, &common.join(&repo.prefix), "module-")
}

fn place(cache: &Path, path: &Path, prefix: &str) -> Result<PathBuf, String> {
    let key = Sha256::digest(path.as_os_str().as_encoded_bytes());
    let name = format!("{prefix}{}", &hex::encode(key)[..16]);
    let folder = cache.join(FOLDER).join(name);
    std::fs::create_dir_all(&folder).map_err(|why| at(&folder, &why))?;
    Ok(folder)
}

/// Start one new generation for the module, even if two worktrees are its first users.
fn current(folder: &Path) -> Result<String, String> {
    let path = folder.join(MARK);
    match std::fs::read_to_string(&path) {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => {
            let _ = atomic::create_new(&path, unique().as_bytes()).map_err(|fault| fault.cause)?;
            std::fs::read_to_string(&path).map_err(|why| at(&path, &why))
        }
        other => other.map_err(|why| at(&path, &why)),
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

/// A killed run may have saved results without checking its inputs afterwards. Retire
/// answers only if its inputs changed. A live neighbour keeps its file for its own check.
fn settle_left(folder: &Path, module: &Path, state: &str) -> Result<(), String> {
    let entries = std::fs::read_dir(folder).map_err(|why| at(folder, &why))?;
    for entry in entries {
        let entry = entry.map_err(|why| at(folder, &why))?;
        let name = entry.file_name();
        let Some(started) = name.to_str().and_then(|name| name.strip_prefix(OPEN)) else {
            continue;
        };
        let held = flock::held(&entry.path());
        if !started.starts_with(state) {
            mark(module)?;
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
