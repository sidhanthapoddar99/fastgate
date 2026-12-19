//! Executable fixtures that other test threads cannot keep from running.

use super::write_script;

/// Threads that each write scripts and run them at once. A script written with a handle of this
/// process stays open for writing in every child another thread forks until that child starts its
/// program, and the kernel refuses to run a file open for writing, so this fails with "Text file
/// busy" unless the script was written outside this process.
#[test]
fn a_script_runs_while_other_threads_write_and_run_theirs() {
    let dir = tempfile::tempdir().expect("a folder");
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let dir = dir.path();
            scope.spawn(move || {
                for round in 0..40 {
                    let script = dir.join(format!("script-{thread}-{round}"));
                    write_script(&script, "#!/bin/sh\nexit 0\n");
                    let ran = std::process::Command::new(&script).status();
                    assert!(ran.as_ref().is_ok_and(|ran| ran.success()), "{ran:?}");
                }
            });
        }
    });
}
