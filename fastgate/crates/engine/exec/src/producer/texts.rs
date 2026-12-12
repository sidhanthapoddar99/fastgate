//! The words a home's faults say, shared with the run that reports them.

use std::fmt::Display;

pub const SLICE_NOT_RETIRED: &str = "the target's systemd invocation could not be retired";
pub const TREE_OUTLIVED_KILL: &str = "the process tree outlived the kill grace";
pub const BAD_ISOLATED_NAME: &str = "the isolated command environment has an invalid variable name";
pub const NATIVE_NEEDS_ALLOCATION: &str = "native cases require an enclosing scoped allocation";

pub fn not_started(program: &str, why: impl Display) -> String {
    format!("`{program}` could not be started: {why}")
}
