//! The shared pass store, tested on real files. Tests that need several processes run this test
//! binary again with `child_process` selected and a role in the environment, so many processes
//! publish, look up, reset and die against one store with no extra binary.

#[path = "cases/capacity.rs"]
mod capacity;
mod cases;
mod common;

use common::procs::{ARG, ROLE, ROOT};
use std::path::PathBuf;

/// The entry point of every child process. Run alone, with no role, it does nothing.
#[test]
#[ignore = "run only as a child of the tests in this binary"]
fn child_process() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(ROOT).expect("the child's root"));
    let arg = std::env::var(ARG).unwrap_or_default();
    common::roles::run(&role, &root, &arg);
}
