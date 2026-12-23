//! A live test's hold on a server's broker locks, to stand in for other runs that hold them.

use crate::lock::Held;
use crate::target::Target;
use std::path::{Path, PathBuf};

/// The port of the first shard of the server that `target`'s session uses, and the server's folder.
pub fn server_of(target: &Target) -> (u16, PathBuf) {
    server_of_run(target.run_file())
}

/// [`server_of`] for the run of `file`.
pub fn server_of_run(file: &crate::RunFile) -> (u16, PathBuf) {
    (file.ports[0], file.server_dir())
}

/// The admissions lock of the server in `dir`, held as a case holds it while it reserves its room.
pub fn hold_admissions(dir: &Path) -> Held {
    crate::capacity::lock_admissions(dir).expect("the admissions lock")
}

/// How many processes wait for the admissions lock of the server in `dir` now.
pub fn admission_waiters(dir: &Path) -> usize {
    crate::lock::blocked_waiters(&dir.join("capacity.lock")).expect("the kernel's lock table")
}

const MANAGEMENT: std::ops::Range<u32> = 0..2;
const SCHEMA: std::ops::Range<u32> = 2..3;

fn places(port: u16, of: std::ops::Range<u32>) -> impl Iterator<Item = PathBuf> {
    let directory = crate::lock::admission_dir().expect("the admission folder");
    of.map(move |index| directory.join(format!("postgres-{port}-{index}.lock")))
}

fn waiters(port: u16, of: std::ops::Range<u32>) -> usize {
    places(port, of)
        .map(|place| crate::lock::blocked_waiters(&place).expect("the kernel's lock table"))
        .sum()
}

fn free(port: u16, of: std::ops::Range<u32>) -> Vec<Held> {
    let exclusive = crate::lock::Mode::Exclusive;
    places(port, of)
        .filter_map(|place| crate::lock::try_acquire(&place, exclusive).expect("a place"))
        .collect()
}

/// How many waiters are blocked on the management places of the server at `port` now.
pub fn management_waiters(port: u16) -> usize {
    waiters(port, MANAGEMENT)
}

/// Every management place of the server at `port` that is free now, held as busy cases hold them.
pub fn free_management_places(port: u16) -> Vec<Held> {
    free(port, MANAGEMENT)
}

/// How many waiters are blocked on the place for work inside a copy at `port` now.
pub fn schema_waiters(port: u16) -> usize {
    waiters(port, SCHEMA)
}

/// The place for work inside a copy at `port`, which must be free, held as a busy case holds it.
pub fn hold_schema_place(port: u16) -> Held {
    free(port, SCHEMA).pop().expect("the place is free")
}

/// Starts the worker that fills the pool of the run of `file`, as its session does. The answer ends
/// it and says what it could not do.
pub fn fill_pool(file: &crate::RunFile) -> impl FnOnce() -> fastgate_diag::Result<()> + use<> {
    let worker = crate::lifecycle::pool::Worker::start(file).expect("a worker");
    let mut worker = worker.expect("a run with a pool");
    move || worker.close()
}

/// How many copies the run of `file` may have in use at once.
pub fn width_of(file: &crate::RunFile) -> u32 {
    file.active_width
}
