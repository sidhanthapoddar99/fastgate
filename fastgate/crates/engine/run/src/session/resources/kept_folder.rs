//! Where no slice answers for a capture's folder, only the owner's proof removes it. On Linux the
//! slice's own end does.
use super::{Session, Workers};
use fastgate_exec::isolation::host::COPIES_SHARE_GRANT as UNSLICED;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;

/// A worker set whose capture folder holds a file, as a shared service's exports do.
fn holding() -> (Workers, PathBuf) {
    let capture = Session::new().unwrap();
    let file = capture.begin_staging().unwrap().join("exports");
    std::fs::write(&file, "in use").unwrap();
    (Workers::new(capture, Instant::now()), file)
}

fn check_kept(file: &std::path::Path) {
    assert_eq!(file.exists(), UNSLICED);
    if UNSLICED {
        let folder = file.parent().and_then(std::path::Path::parent).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn a_proved_end_removes_the_folder() {
    let (workers, file) = holding();
    workers.finish(None, true, false);
    assert!(!file.exists());
}

#[test]
fn a_borrower_that_may_live_keeps_the_folder() {
    let (workers, file) = holding();
    workers.finish(None, false, false);
    check_kept(&file);
}

#[test]
fn an_uncertain_setup_keeps_the_folder() {
    let (workers, file) = holding();
    workers.uncertain.store(true, Ordering::Release);
    workers.finish(None, true, false);
    check_kept(&file);
}
