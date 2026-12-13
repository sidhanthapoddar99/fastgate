//! The cache mypy keeps between runs, in a folder of the unit's own in fastgate's home. It is kept
//! only from a run fastgate could judge, and only while what mypy leaves out of its keys is the
//! same.

use crate::run::{BuildDirFault, Ctx, Watch, build_dir, invoke};
use crate::tool::Argv;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::fs::regular;
use fastgate_workspace::check::Unit;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{fs, io};

/// The folder, held by this run alone. mypy fills it before fastgate reads what mypy reported. So
/// the mark of a judged run is gone while mypy runs, and a folder with no mark, or with the mark of
/// another config, is emptied first.
pub(crate) struct Cache {
    mark: PathBuf,
    stamp: String,
    _alone: FileLock,
}

/// Turns on the cache in `argv` and holds its folder.
pub(crate) fn take(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    argv: &mut Argv,
) -> invoke::Result<Cache> {
    let mut key = Sha256::new();
    key.update(unit.cwd(ctx.root).as_os_str().as_encoded_bytes());
    key.update([0]);
    key.update(&unit.name);
    let key = fastgate_base::hex::encode(&key.finalize()[..16]);
    let dir = build_dir(ctx, &format!("mypy-{key}")).map_err(|fault| match fault {
        BuildDirFault::Home(fault) => fault,
        _ => invoke::unreadable(unit, "has no folder outside the checkout for mypy's cache"),
    })?;
    let words = dir
        .to_str()
        .ok_or_else(|| invoke::unreadable(unit, "needs a UTF-8 path for mypy's cache"))?;
    turn_on(argv, words);
    Cache::open(&dir, stamp(unit, ctx, watch)?)
        .map_err(|e| invoke::unreadable(unit, &format!("could not prepare mypy's cache: {e}")))
}

/// Puts the words that keep the cache in `dir` where `argv` turns it off.
pub(crate) fn turn_on(argv: &mut Argv, dir: &str) {
    for word in &mut argv.tail {
        if word == "--no-incremental" {
            *word = "--incremental".into();
        } else if word == super::MYPY_NULL_CACHE {
            *word = format!("--cache-dir={dir}");
        }
    }
}

/// A digest of the unit and of the text of each config mypy can read, because mypy leaves options
/// such as `warn_redundant_casts` out of its own keys.
fn stamp(unit: &Unit, ctx: &Ctx<'_>, watch: &Watch) -> invoke::Result<String> {
    let mut all = Sha256::new();
    all.update(format!("{unit:?}"));
    for config in &watch.configs {
        let text = regular::read(&ctx.root.join(config), crate::tools::chains::MAX_CONFIG)
            .map_err(|_| invoke::unreadable(unit, &format!("could not read `{config}`")))?;
        all.update(format!("\0{config}\0{:?}\0", text.as_ref().map(Vec::len)));
        all.update(text.unwrap_or_default());
    }
    Ok(fastgate_base::hex::encode(all.finalize()))
}

impl Cache {
    fn open(dir: &Path, stamp: String) -> io::Result<Self> {
        let alone = FileLock::exclusive(open_lock_file(&dir.with_extension("lock"))?)?;
        let mark = dir.with_extension("judged");
        let last = match fs::read(&mark) {
            Ok(last) => {
                fs::remove_file(&mark)?;
                Some(last)
            }
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => None,
            Err(other) => return Err(other),
        };
        if last.as_deref() != Some(stamp.as_bytes()) {
            fs::remove_dir_all(dir)?;
            let _ = fastgate_store::entry_dir(dir).map_err(|d| io::Error::other(d.cause))?;
        }
        Ok(Self {
            mark,
            stamp,
            _alone: alone,
        })
    }

    /// Lets the next run use what this one cached, unless one of the files mypy `read` is so new
    /// that an edit can still get the same time: mypy takes a file for unchanged while its size
    /// and the whole second of its time are. A mark that cannot be written costs only speed.
    pub(crate) fn keep(self, read: &BTreeSet<String>) {
        let second = |time: SystemTime| {
            let since = time.duration_since(SystemTime::UNIX_EPOCH);
            since.map_or(0, |since| since.as_secs())
        };
        // A file's time comes from a clock that can be some milliseconds behind.
        let now = second(SystemTime::now() - Duration::from_millis(20));
        let settled = |path: &String| {
            let time = fs::metadata(path).and_then(|meta| meta.modified());
            time.is_ok_and(|time| second(time) < now)
        };
        if read.iter().all(settled) {
            let _ = fs::write(&self.mark, &self.stamp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_judged_run_over_settled_files_leaves_its_cache_to_the_next_one_like_it() {
        let home = tempfile::tempdir().expect("a folder");
        let dir = home.path().join("mypy-1");
        fs::create_dir(&dir).expect("the cache folder");
        let source = home.path().join("a.py");
        let written = |at: SystemTime| {
            let file = fs::File::create(&source).expect("a source");
            file.set_modified(at).expect("its time");
        };
        let long_ago = SystemTime::now() - Duration::from_secs(60);
        let read = BTreeSet::from([source.to_str().expect("UTF-8").to_owned()]);
        // Whether a run under `stamp` still finds what the last one cached.
        let finds = |stamp: &str| {
            let cache = Cache::open(&dir, stamp.to_owned()).expect("open");
            let found = dir.join("3.14/a.meta.ff").is_file();
            fs::create_dir_all(dir.join("3.14")).expect("a nested folder");
            fs::write(dir.join("3.14/a.meta.ff"), "clean").expect("an answer");
            (cache, found)
        };
        written(long_ago);
        let (first, _) = finds("one");
        first.keep(&read);
        let (refused, found) = finds("one");
        assert!(found);
        drop(refused);
        let (third, found) = finds("one");
        assert!(!found, "a run that was not judged");
        third.keep(&read);
        let (other, found) = finds("two");
        assert!(!found, "another config's answers");
        written(SystemTime::now());
        other.keep(&read);
        assert!(!finds("two").1, "an edit can still get the same time");
    }
}
