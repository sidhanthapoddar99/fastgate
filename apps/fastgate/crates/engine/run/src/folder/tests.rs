use super::*;

/// A test run of this crate alone takes scratch from the fixture runtime, never the account's:
/// the fixture folder is on disk, so scratch is either refused as not tmpfs there, or made there.
#[test]
fn a_test_run_of_this_crate_alone_keeps_scratch_in_the_fixture_runtime() {
    let fixture = std::path::PathBuf::from(
        std::env::var_os("FG_TEST_RUNTIME").expect("the checkout's Cargo config names one"),
    );
    let home = tempfile::tempdir().expect("home");
    let run = format!("run-isolation-{}", std::process::id());
    match Scratch::start(home.path(), &run, &mut Vec::new()) {
        Ok(scratch) => assert!(
            scratch.path().starts_with(&fixture),
            "{}",
            scratch.path().display()
        ),
        Err(fault) => assert!(
            fault.cause.contains(&fixture.display().to_string()),
            "{fault}"
        ),
    }
}
