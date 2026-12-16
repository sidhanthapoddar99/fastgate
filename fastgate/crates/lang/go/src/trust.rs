//! Whether Go's saved test results may answer in this checkout.
//!
//! Go keys a file that a test opened by its name, size and modification time, and it reads those
//! only after the test ended. So it gives a stale pass in two cases, and this module finds both
//! from the same list of files, before and after the run:
//!
//! - A file changed while the tests ran. The pass is of the old content, saved under the new time.
//! - A file changed and kept its size and modification time, as `cp -p` and `touch -r` leave it.
//!   The time of its last status change still tells, where the platform gives one.
//!
//! After either, the results saved before are never asked for again: every later run carries a new
//! `-skip` pattern that no test can match, and Go keys each result by that pattern.

use fastgate_base::fs::{atomic, file, flock};
use fastgate_base::hex;
use fastgate_workspace::git::Repo;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The folder inside Go's build cache that says which results of each module to leave alone. It
/// lives there so it goes when the results go.
const FOLDER: &str = "fastgate";
/// Holds the pattern's word since the last change that Go could not see.
const MARK: &str = "mark";
/// A run that goes on, or was killed, with the state of the files when it started in its name.
const OPEN: &str = "open-";
/// Go saves no result that read a file this young, so a status change this soon after the last
/// write was there when a result was saved.
const YOUNG: i64 = 2;

type Time = (i64, i64);

/// The files a test of the module could open, each as it is now.
struct Files {
    seen: BTreeMap<String, Option<(u64, Time, Option<Time>)>>,
    /// The latest status change that a file's modification time does not show.
    hidden: Option<Time>,
}

/// One run that lets Go answer from its saved results.
pub(crate) struct Trust {
    folder: PathBuf,
    root: PathBuf,
    before: Files,
    word: Option<String>,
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
        let before = Files::read(&root)?;
        let state = before.digest();
        settle_left(&folder, &state)?;
        if forget {
            mark(&folder)?;
        }
        let (open, lock) = open(&folder, &state)?;
        let mark = read(&folder.join(MARK))?;
        Ok(Self {
            word: word(mark.as_deref(), before.hidden),
            folder,
            root,
            before,
            open,
            _lock: lock,
        })
    }

    /// The flag that keeps Go from results saved before the last change it could not see. A `:` is
    /// in no test's name, so the pattern skips nothing.
    pub(crate) fn skip(&self) -> Option<String> {
        let word = self.word.as_ref()?;
        Some(format!("-skip=^fastgate:{word}$"))
    }

    /// Reads the files again after the run. When one changed and Go `saved` results meanwhile, the
    /// next run leaves them alone, and this names the file.
    pub(crate) fn finish(self, saved: bool) -> Result<Option<String>, String> {
        let changed = if saved {
            let after = Files::read(&self.root)?;
            self.before.changed(&after)
        } else {
            None
        };
        if changed.is_some() {
            mark(&self.folder)?;
        }
        // A file that stays only makes a later run look again.
        let _ = std::fs::remove_file(&self.open);
        Ok(changed)
    }
}

impl Files {
    /// Every file below `root` that Git tracks or would add. Git lists them now, and never from a
    /// listing the process kept, because a file that came since must make the state differ from
    /// the one a left run started with. A Go file outside a `testdata` folder is left out, because
    /// Go keys it by content where a program is built from it.
    fn read(root: &Path) -> Result<Self, String> {
        let listed = Repo::open_kept(root).and_then(|repo| repo.file_candidates());
        let listed = listed.map_err(|fault| fault.cause)?;
        let mut files = Self {
            seen: BTreeMap::new(),
            hidden: None,
        };
        for name in listed {
            if name.ends_with(".go") && !name.split('/').any(|part| part == "testdata") {
                continue;
            }
            let path = root.join(&name);
            let stamp = match std::fs::metadata(&path) {
                Ok(meta) if meta.is_dir() => continue,
                Ok(meta) => Some((meta.len(), file::modified(&meta), file::changed(&meta))),
                Err(why) if file::is_absent(&why) => None,
                Err(why) => return Err(at(&path, &why)),
            };
            if let Some((_, modified, Some(changed))) = stamp
                && changed.0 - modified.0 >= YOUNG
            {
                files.hidden = files.hidden.max(Some(changed));
            }
            files.seen.insert(name, stamp);
        }
        Ok(files)
    }

    fn digest(&self) -> String {
        let mut hash = Sha256::new();
        for (name, stamp) in &self.seen {
            hash.update(format!("{name}\0{stamp:?}\0"));
        }
        hex::encode(hash.finalize())[..32].to_owned()
    }

    /// One file that is not in `after` as it is here.
    fn changed(&self, after: &Self) -> Option<String> {
        let gone = self
            .seen
            .iter()
            .find(|(name, stamp)| after.seen.get(*name) != Some(stamp));
        let new = || {
            let mut names = after.seen.keys();
            names.find(|name| !self.seen.contains_key(*name))
        };
        gone.map(|(name, _)| name).or_else(new).cloned()
    }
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

/// Deals with runs that did not finish. Their results may be saved, so a change since one started
/// counts as a change during it. A run that still goes on keeps its file and looks for itself too.
fn settle_left(folder: &Path, state: &str) -> Result<(), String> {
    let entries = std::fs::read_dir(folder).map_err(|why| at(folder, &why))?;
    for entry in entries {
        let entry = entry.map_err(|why| at(folder, &why))?;
        let name = entry.file_name();
        let Some(started) = name.to_str().and_then(|name| name.strip_prefix(OPEN)) else {
            continue;
        };
        if !started.starts_with(state) {
            mark(folder)?;
        }
        if flock::held(&entry.path()) == Some(false) {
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

fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(why) => Err(at(path, &why)),
    }
}

fn word(mark: Option<&str>, hidden: Option<Time>) -> Option<String> {
    (mark.is_some() || hidden.is_some()).then(|| {
        let text = format!("{mark:?} {hidden:?}");
        hex::encode(Sha256::digest(text))[..16].to_owned()
    })
}

/// A word no other run of this user writes.
fn unique() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "{}-{}-{}",
        since.as_nanos(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn at(path: &Path, why: &std::io::Error) -> String {
    format!("{} could not be read or written: {why}", path.display())
}

#[cfg(test)]
mod tests;
