use super::*;
use crate::Coarse;
use rustix::fd::BorrowedFd;
use std::{
    cell::Cell,
    fs,
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
use tempfile::TempDir;

fn fixture(bytes: &[u8]) -> (TempDir, Root, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    fs::write(base.join("file"), bytes).unwrap();
    let root = Root::pin(&base).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.stat(Path::new("file")).unwrap().settled(Coarse::now()) {
        assert!(
            Instant::now() < deadline,
            "the clock never passed the ctime"
        );
        std::thread::yield_now();
    }
    (dir, root, base.join("file"))
}

fn read_with(root: &Root, lease: &dyn Lease, probe: &Probe<'_>) -> Result<GuardedRead, Refused> {
    guarded(root, Path::new("file"), Want::Content, lease, probe)
}

#[test]
fn a_file_changed_between_the_two_stamps_is_refused() {
    let (_dir, root, file) = fixture(b"before");
    let append = || {
        let mut handle = fs::OpenOptions::new().append(true).open(&file).unwrap();
        handle.write_all(b" and after").unwrap();
    };
    let probe = Probe {
        between: &append,
        coarse: &Coarse::now,
    };
    assert_eq!(read_with(&root, &NoLease, &probe), Err(Refused::Changed));
}

#[test]
fn an_unsettled_ctime_is_refused() {
    let (_dir, root, _file) = fixture(b"bytes");
    let changed = root.stat(Path::new("file")).unwrap().changed();
    let at_the_ctime = move || Coarse::from_nanos(changed);
    let probe = Probe {
        between: &|| {},
        coarse: &at_the_ctime,
    };
    assert_eq!(read_with(&root, &NoLease, &probe), Err(Refused::Unsettled));
    assert!(read_with(&root, &NoLease, &Probe::LIVE).is_ok());
}

/// The coarse clock reads the ctime until the bytes have been read, then has passed it. A write in
/// the ctime's own tick during the read could leave the stamp as it was, so the bytes read are
/// proved only by a clock that had passed the ctime before the read began.
#[test]
fn a_ctime_that_settles_only_during_the_read_is_refused() {
    let (_dir, root, _file) = fixture(b"bytes");
    let changed = root.stat(Path::new("file")).unwrap().changed();
    let read = Cell::new(false);
    let after_the_read = || read.set(true);
    let clock = || Coarse::from_nanos(if read.get() { i64::MAX } else { changed });
    let probe = Probe {
        between: &after_the_read,
        coarse: &clock,
    };
    assert_eq!(read_with(&root, &NoLease, &probe), Err(Refused::Unsettled));
    let passed = || Coarse::from_nanos(i64::MAX);
    let settled = Probe {
        between: &|| {},
        coarse: &passed,
    };
    assert!(read_with(&root, &NoLease, &settled).is_ok());
}

/// A lease that is granted, then reports whether it was kept as told.
struct Granted {
    kept: bool,
    asked: AtomicU32,
}

impl Lease for Granted {
    fn take(&self, _file: BorrowedFd<'_>) -> Result<LeaseProof, Errno> {
        Ok(LeaseProof::Held)
    }

    fn kept(&self, _file: BorrowedFd<'_>) -> bool {
        self.asked.fetch_add(1, Ordering::Relaxed);
        self.kept
    }
}

#[test]
fn a_held_lease_must_still_be_held_after_the_read() {
    let (_dir, root, _file) = fixture(b"bytes");
    let lost = Granted {
        kept: false,
        asked: AtomicU32::new(0),
    };
    assert_eq!(
        read_with(&root, &lost, &Probe::LIVE),
        Err(Refused::LeaseBroken)
    );
    let kept = Granted {
        kept: true,
        asked: AtomicU32::new(0),
    };
    let read = read_with(&root, &kept, &Probe::LIVE).unwrap();
    assert_eq!(read.lease(), LeaseProof::Held);
    assert_eq!(read.lease().operational_reason(), None);
    assert_eq!(kept.asked.load(Ordering::Relaxed), 1);
}

struct Refusing;

impl Lease for Refusing {
    fn take(&self, _file: BorrowedFd<'_>) -> Result<LeaseProof, Errno> {
        Err(Errno::AGAIN)
    }

    fn kept(&self, _file: BorrowedFd<'_>) -> bool {
        false
    }
}

#[test]
fn a_lease_refused_because_of_a_writer_refuses_the_read() {
    let (_dir, root, _file) = fixture(b"bytes");
    assert_eq!(
        read_with(&root, &Refusing, &Probe::LIVE),
        Err(Refused::Errno(Errno::AGAIN))
    );
}
