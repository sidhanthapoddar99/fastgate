//! The words a target's producer faults say. They live in one place so every backend that starts,
//! kills or retires a producer reports a fault in the same words, and a test pins each one.

use fastgate_exec::producer::texts as producer;
use std::fmt::Display;
use std::path::Path;

pub(crate) const NO_EXECUTABLE: &str = "the child has no executable";
pub(crate) const LEFT_BEHIND: &str =
    "processes the child left behind held its output past the grace, and were killed";
pub(crate) const STARTUP_CAP: &str = "the time cap expired before workload exec could be confirmed";
pub(crate) const BAD_ISOLATED_NAME: &str = producer::BAD_ISOLATED_NAME;
pub(crate) const NO_TMPDIR: &str = "the queue's TMPDIR could not be carried";
pub(crate) const NATIVE_NEEDS_ALLOCATION: &str = producer::NATIVE_NEEDS_ALLOCATION;
pub(crate) const CASES_UNPROVEN: &str = "the case backend cannot prove process-tree retirement";

pub(crate) fn not_retired(retire: impl std::fmt::Debug) -> String {
    format!("a producer's tree did not retire cleanly ({retire:?})")
}

pub(crate) fn marker_kept(marker: &Path, why: impl Display) -> String {
    format!(
        "could not remove startup marker {}: {why}",
        marker.display()
    )
}

pub(crate) fn not_executed(program: &str, log: &Path) -> String {
    format!("`{program}` could not be executed; see {}", log.display())
}

pub(crate) fn unplaced(why: impl Display, log: &Path) -> String {
    format!(
        "the child did not reach the start of its command inside the slice with swap off ({why}); see {}",
        log.display()
    )
}

pub(crate) fn unstarted(program: &str, why: impl Display, log: &Path) -> String {
    format!(
        "`{program}` could not be started ({why}); see {}",
        log.display()
    )
}

pub(crate) fn exit_line(exit: Option<i32>, wall: std::time::Duration) -> String {
    format!("exit {exit:?} after {:.1}s", wall.as_secs_f64())
}
