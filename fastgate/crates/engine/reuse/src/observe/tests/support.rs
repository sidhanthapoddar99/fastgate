use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use rustix::time::{ClockId, Timespec, clock_getres, clock_gettime};

use super::super::{Observed, Observer, Watched};

/// A real, absolute temporary folder, so observed paths compare equal to the ones built here.
pub(super) fn root() -> (tempfile::TempDir, PathBuf) {
    // A queue supervisor lists its TMPDIR to measure space. Those are real
    // directory reads to inotify, so keep the watched tree outside that walk.
    let dir = match std::env::var_os("FG_TEST_RUNTIME") {
        Some(base) => {
            fs::create_dir_all(&base).unwrap();
            tempfile::tempdir_in(base).unwrap()
        }
        None => tempfile::tempdir().unwrap(),
    };
    let path = fs::canonicalize(dir.path()).unwrap();
    (dir, path)
}

pub(super) fn put(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

pub(super) fn read(path: &Path) {
    fs::read(path).unwrap();
}

pub(super) fn stamp(time: Timespec) -> (i64, i64) {
    (time.tv_sec, time.tv_nsec)
}

/// Returns once the coarse clock reads later than every file's change time plus one tick, so a
/// moment taken now places all of them before the observer's bound.
pub(super) fn settle(paths: &[&Path]) {
    let latest = paths
        .iter()
        .map(|path| {
            let meta = fs::symlink_metadata(path).unwrap();
            (meta.ctime(), meta.ctime_nsec())
        })
        .max()
        .unwrap();
    let tick = clock_getres(ClockId::RealtimeCoarse);
    let mut bound = (latest.0 + tick.tv_sec, latest.1 + tick.tv_nsec);
    if bound.1 >= 1_000_000_000 {
        bound = (bound.0 + 1, bound.1 - 1_000_000_000);
    }
    while stamp(clock_gettime(ClockId::RealtimeCoarse)) <= bound {
        std::thread::yield_now();
    }
}

pub(super) fn arm(root: &Path) -> Observer {
    Observer::arm(Watched {
        roots: &[root.to_path_buf()],
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    })
}

pub(super) fn set(paths: &[&Path]) -> BTreeSet<PathBuf> {
    paths.iter().map(|path| path.to_path_buf()).collect()
}

pub(super) fn quiet(observed: &Observed) {
    assert_eq!(observed.gaps, Vec::new());
}
