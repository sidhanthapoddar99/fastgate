//! A live test's hold on a server's broker locks, to stand in for other runs that hold them.

use crate::lock::Held;
use crate::target::Target;
use std::path::{Path, PathBuf};

/// The port of the first shard of the server that `target`'s session uses, and the server's folder.
pub fn server_of(target: &Target) -> (u16, PathBuf) {
    let file = target.run_file();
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

/// How many waiters are blocked on the management places of the server at `port` now.
pub fn management_waiters(port: u16) -> usize {
    let directory = crate::lock::admission_dir().expect("the admission folder");
    (0..2)
        .map(|index| {
            let place = directory.join(format!("postgres-{port}-{index}.lock"));
            crate::lock::blocked_waiters(&place).expect("the kernel's lock table")
        })
        .sum()
}

/// Every management place of the server at `port` that is free now, held as busy cases hold them.
pub fn free_management_places(port: u16) -> Vec<Held> {
    let directory = crate::lock::admission_dir().expect("the admission folder");
    (0..2)
        .filter_map(|index| {
            let place = directory.join(format!("postgres-{port}-{index}.lock"));
            crate::lock::try_acquire(&place, crate::lock::Mode::Exclusive).expect("a place")
        })
        .collect()
}
