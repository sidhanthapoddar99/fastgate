//! The small limits a fixture runs its own fastgate with, on every Unix.
use std::process::Command;

pub(crate) const LIGHT_JOBS: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "512");
/// What each granted thread adds to a run's ask, for a test that counts how many compiler jobs a
/// build starts, or which cases run beside it: a compiler job of 2 GiB for each thread, and room
/// beside them for a case of 1.5 GiB on every second thread. Outside fixtures a thread adds 2 GiB.
/// The grant must fit in the test's own memory, so only such tests ask for it.
#[cfg(target_os = "linux")]
pub(crate) const RUN_MEMORY: (&str, &str) = ("FG_TEST_THREAD_MEMORY_MIB", "3072");
pub(crate) const NATIVE_MEMORY: &str = "FG_TEST_NATIVE_MEMORY_MIB";
pub(crate) const ADMISSION_TIMEOUT: &str = "FG_TEST_ADMISSION_TIMEOUT_MS";

/// A fixture admits its own tiny workload inside the test process's memory scope.
pub(crate) fn fixture_admission(command: &mut Command) {
    command
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .env(NATIVE_MEMORY, "256")
        .env(ADMISSION_TIMEOUT, "10000");
}
