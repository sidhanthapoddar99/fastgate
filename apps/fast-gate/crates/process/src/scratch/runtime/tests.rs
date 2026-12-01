//! A test build keeps to its fixture runtime and never reaches the account's scratch.

use super::*;
use crate::scratch::{RootLock, Scratch, lock::lock_file};

/// The account's two real scratch roots: the runtime one and the temporary folder's fallback.
fn account_roots() -> [PathBuf; 2] {
    let uid = rustix::process::geteuid().as_raw();
    [
        crate::process::manager::runtime_dir().join("fastgate/scratch"),
        std::env::temp_dir().join(format!("fastgate-tools-{uid}/scratch")),
    ]
}

#[test]
fn a_test_build_never_locks_the_accounts_scratch() {
    for root in account_roots() {
        let taken = RootLock::take(&root).map(drop);
        assert!(
            taken.is_err_and(|e| e
                .to_string()
                .contains("never touches the account's scratch")),
            "{}",
            root.display()
        );
        let opened = lock_file(&root.join("some-run/.lock")).map(drop);
        assert!(opened.is_err(), "{}", root.display());
    }
}

#[test]
fn a_capture_takes_its_scratch_from_the_fixture_runtime() {
    let fixture = PathBuf::from(
        std::env::var_os("FG_TEST_RUNTIME").expect("the checkout's Cargo config names one"),
    );
    let run = format!("capture-isolation-{}", std::process::id());
    let scratch = Scratch::for_capture(&run).expect("capture scratch");
    assert!(
        scratch.path().starts_with(&fixture),
        "{} is outside the fixture runtime {}",
        scratch.path().display(),
        fixture.display()
    );
    for root in account_roots() {
        assert!(!scratch.path().starts_with(&root), "{}", root.display());
    }
}
