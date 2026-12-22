//! The CPU time this process and the children it started have used so far.

use crate::proc::{Stat, stat_path};
use nix::sys::resource::{UsageWho, getrusage};
use nix::sys::time::TimeValLike;

/// Microseconds used by this process, by every child it has waited for with all those waited for in
/// turn, and by each registered child that still runs or was not waited for yet. A grandchild that
/// still runs is not in it, so the answer can be too low and is never too high. So take a difference
/// only from a moment when this process had started nothing.
pub fn used_us() -> Option<u64> {
    // Children waited for come first: one reaped between the two reads is then missed, not counted
    // twice.
    let ended = usage_us(UsageWho::RUSAGE_CHILDREN)?;
    let live: u64 = crate::reaper::registered()
        .into_iter()
        .filter_map(|pid| child_us(pid.as_raw_nonzero().get()))
        .sum();
    Some(usage_us(UsageWho::RUSAGE_SELF)? + ended + live)
}

fn usage_us(who: UsageWho) -> Option<u64> {
    let usage = getrusage(who).ok()?;
    let used = usage.user_time().num_microseconds() + usage.system_time().num_microseconds();
    u64::try_from(used).ok()
}

/// What a child of this process has used, with the children it waited for. A register entry can name
/// a process that ended and whose number was taken since, so only a child of this process counts.
fn child_us(pid: i32) -> Option<u64> {
    let text = std::fs::read(stat_path(pid)).ok()?;
    let stat = Stat::parse_bytes(&text)?;
    if stat.parent::<u32>()? != std::process::id() {
        return None;
    }
    let ticks: u64 = (14..=17)
        .filter_map(|field| stat.number::<u64>(field))
        .sum();
    Some(ticks * 1_000_000 / rustix::param::clock_ticks_per_second())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A helper counts while it runs, and goes on counting once it was waited for.
    #[test]
    fn a_child_counts_while_it_runs_and_after_it_was_reaped() {
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "i=0; while [ $i -lt 400000 ]; do i=$((i+1)); done; echo; read x",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let before = usage_us(UsageWho::RUSAGE_CHILDREN).expect("usage");
        let mut child = crate::reaper::spawn(&mut command).expect("a child");
        let mut line = [0];
        let out = child.stdout.as_mut().expect("its output");
        std::io::Read::read_exact(out, &mut line).expect("its work is done");
        let pid = i32::try_from(child.id()).expect("a pid");
        let live = child_us(pid).expect("a live child");
        assert!(live >= 20_000, "{live} us");
        assert!(used_us().expect("usage") >= live);
        drop(child.stdin.take());
        child.wait().expect("waited");
        let reaped = usage_us(UsageWho::RUSAGE_CHILDREN).expect("usage") - before;
        assert!(reaped + 20_000 >= live, "{reaped} after {live}");
        assert!(child_us(pid).is_none(), "it counts once");
    }

    #[test]
    fn a_process_that_is_no_child_does_not_count() {
        assert_eq!(child_us(1), None);
        let own = i32::try_from(std::process::id()).expect("a pid");
        assert_eq!(child_us(own), None);
    }
}
