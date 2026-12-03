//! A scratch tree pinned as a root, and the helpers the tests share.

use fastgate_answer::{Coarse, End, Kind, Root, Stamp};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// The longest a test waits for the coarse clock to pass a ctime. One clock tick is a few
/// milliseconds; the margin covers a loaded machine.
const SETTLE_LIMIT: Duration = Duration::from_secs(10);

pub struct Tree {
    _dir: TempDir,
    base: PathBuf,
    pub root: Root,
}

impl Tree {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("scratch folder");
        let base = dir.path().canonicalize().expect("canonical scratch path");
        let root = Root::pin(&base).expect("pin the scratch folder");
        Self {
            _dir: dir,
            base,
            root,
        }
    }

    pub fn path(&self, label: &str) -> PathBuf {
        self.base.join(label)
    }

    pub fn write(&self, label: &str, bytes: &[u8]) {
        let path = self.path(label);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent folders");
        }
        fs::write(path, bytes).expect("write a fixture file");
    }

    pub fn mkdir(&self, label: &str) {
        fs::create_dir_all(self.path(label)).expect("fixture folder");
    }

    pub fn link(&self, label: &str, target: &str) {
        symlink(target, self.path(label)).expect("fixture link");
    }

    /// Waits until the stamp of `label` is settled, so any later change must move it.
    pub fn settle(&self, label: &str) -> Stamp {
        settle(&self.root, Path::new(label))
    }
}

pub fn settle(root: &Root, label: &Path) -> Stamp {
    let deadline = Instant::now() + SETTLE_LIMIT;
    loop {
        let stamp = root.stat(label).expect("stamp the label");
        if stamp.settled(Coarse::now()) {
            return stamp;
        }
        assert!(
            Instant::now() < deadline,
            "the clock never passed the ctime of {label:?}"
        );
        std::thread::yield_now();
    }
}

/// The label and kind a lookup found, failing the test when it found nothing.
pub fn found(end: &End) -> (&Path, Kind) {
    match end {
        End::Found { label, stamp } => (label, stamp.kind()),
        other => panic!("expected an object, got {other:?}"),
    }
}
