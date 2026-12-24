//! The small limits a fixture runs its own fastgate with, on every Unix.
use std::process::Command;

pub(crate) const LIGHT_JOBS: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "512");
/// What each granted thread adds to a run's ask, for a test that counts how many compiler jobs a
/// build starts: with the first ask, a compiler job of 2 GiB for each thread and room for a case of
/// 1.5 GiB beside them, at any width. Outside fixtures a thread adds 2 GiB. The test's own run
/// charges it as one case, so such tests stay narrow and only they ask for it.
#[cfg(target_os = "linux")]
pub(crate) const RUN_MEMORY: (&str, &str) = ("FG_TEST_THREAD_MEMORY_MIB", "2560");
pub(crate) const NATIVE_MEMORY: &str = "FG_TEST_NATIVE_MEMORY_MIB";
pub(crate) const ADMISSION_TIMEOUT: &str = "FG_TEST_ADMISSION_TIMEOUT_MS";

/// A fixture admits its own tiny workload inside the test process's memory scope. A run that waits there
/// waits for another one of the same test, and a full machine can hold that one for long. So the limit
/// only ends a wait that nothing would end.
pub(crate) fn fixture_admission(command: &mut Command) {
    command
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .env(NATIVE_MEMORY, "256")
        .env(ADMISSION_TIMEOUT, "60000");
}
