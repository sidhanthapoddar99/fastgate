//! The small limits a fixture runs its own fastgate with, on every Unix.
use std::process::Command;

pub(crate) const LIGHT_JOBS: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "512");
/// A plain run's first ask and what each granted thread adds to it, for a test that counts how many
/// compiler jobs a build starts, or which cases run beside it: a compiler job of 2 GiB for each
/// thread and room for a case of 1.5 GiB beside them. Outside fixtures a thread adds 2 GiB.
pub(crate) const RUN_MEMORY: [(&str, &str); 2] = [
    ("FG_TEST_COLD_MEMORY_MIB", "4096"),
    ("FG_TEST_THREAD_MEMORY_MIB", "2560"),
];
pub(crate) const NATIVE_MEMORY: &str = "FG_TEST_NATIVE_MEMORY_MIB";
pub(crate) const ADMISSION_TIMEOUT: &str = "FG_TEST_ADMISSION_TIMEOUT_MS";

/// A fixture admits its own tiny workload inside the test process's memory scope.
pub(crate) fn fixture_admission(command: &mut Command) {
    command
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .env(NATIVE_MEMORY, "256")
        .env(ADMISSION_TIMEOUT, "10000");
}
