//! How a Job unit's producers are shown retired: the kernel's count of the Job's live processes
//! must reach zero within the grace after the leader ended. A count still above zero then is a
//! tree that outlived its leader: the Job is ended, and the count must reach zero again. A count
//! that cannot be read, or a Job still holding a process after it was ended, is unknown, never
//! retired. A plain function over the count, so it is tested where no Job exists.

use crate::process::Retire;
use crate::producer::Retired;
use std::time::{Duration, Instant};

/// How often the count is read.
const POLL: Duration = Duration::from_millis(5);

/// How long an ended Job may take to count no process.
pub(crate) const AFTER_KILL: Duration = Duration::from_secs(5);

/// Retires a Job whose live processes `active` counts, ending it with `kill` when the count stays
/// above zero past `grace`, and waiting up to `after_kill` for the ended Job to count none.
pub(crate) fn retire(
    active: &mut dyn FnMut() -> Result<u32, String>,
    kill: &mut dyn FnMut() -> Result<(), String>,
    grace: Duration,
    after_kill: Duration,
) -> Retired {
    match empty_within(active, grace) {
        Err(why) => return unknown(why),
        Ok(true) => {
            return Retired {
                retire: Retire::Clean,
                fault: None,
            };
        }
        Ok(false) => {}
    }
    if let Err(why) = kill() {
        return unknown(format!("the Job could not be ended: {why}"));
    }
    match empty_within(active, after_kill) {
        Ok(true) => Retired {
            retire: Retire::Killed,
            fault: None,
        },
        Ok(false) => unknown("the Job still held processes after it was ended".into()),
        Err(why) => unknown(why),
    }
}

fn unknown(why: String) -> Retired {
    Retired {
        retire: Retire::Unknown,
        fault: Some(why),
    }
}

/// Whether the count reads zero before `within` passes.
fn empty_within(
    active: &mut dyn FnMut() -> Result<u32, String>,
    within: Duration,
) -> Result<bool, String> {
    let end = Instant::now() + within;
    loop {
        if active()? == 0 {
            return Ok(true);
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(left.min(POLL));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// Gives `counts` in turn, then the last one forever, and notes each kill.
    fn run(counts: &[Result<u32, &str>], killed_from: Option<usize>) -> (Retired, usize) {
        let reads = Cell::new(0usize);
        let kills = Cell::new(0usize);
        let counts = RefCell::new(counts.to_vec());
        let mut active = || {
            let i = reads.get();
            reads.set(i + 1);
            let counts = counts.borrow();
            let value = counts[i.min(counts.len() - 1)];
            match (value, killed_from) {
                (Ok(_), Some(from)) if kills.get() > 0 && i >= from => Ok(0),
                (value, _) => value.map_err(str::to_owned),
            }
        };
        let mut kill = || {
            kills.set(kills.get() + 1);
            Ok(())
        };
        let short = Duration::from_millis(30);
        let retired = retire(&mut active, &mut kill, short, short);
        (retired, kills.get())
    }

    #[test]
    fn a_job_that_counts_no_process_is_retired_clean_without_a_kill() {
        let (retired, kills) = run(&[Ok(2), Ok(1), Ok(0)], None);
        assert_eq!(retired.retire, Retire::Clean);
        assert_eq!(kills, 0);
    }

    #[test]
    fn one_running_member_is_never_counted_as_retired() {
        let (retired, kills) = run(&[Ok(1)], None);
        assert_eq!(retired.retire, Retire::Unknown, "{retired:?}");
        assert_eq!(kills, 1, "a tree that outlived the grace is ended");
        assert!(retired.fault.is_some());
    }

    #[test]
    fn a_tree_that_outlives_the_grace_is_killed_and_shown_gone() {
        let (retired, kills) = run(&[Ok(1)], Some(0));
        assert_eq!(retired.retire, Retire::Killed);
        assert_eq!(kills, 1);
    }

    #[test]
    fn an_unreadable_count_is_unknown_never_clean() {
        let (retired, kills) = run(&[Err("no access")], None);
        assert_eq!(retired.retire, Retire::Unknown);
        assert_eq!(kills, 0);
        assert_eq!(retired.fault.as_deref(), Some("no access"));
    }
}

/// A parent name is supplied only after proving its identity and membership.
#[cfg(any(windows, test))]
pub(crate) fn telemetry_only(count: u32, child: &str, parent: Option<&str>) -> bool {
    count == 1
        && child.eq_ignore_ascii_case("vctip.exe")
        && parent.is_some_and(|name| name.eq_ignore_ascii_case("link.exe"))
}

#[cfg(test)]
mod telemetry_tests {
    use super::*;

    #[test]
    fn only_the_single_telemetry_child_of_a_proved_job_linker_is_disposable() {
        let link = Some("link.exe");
        let tip = "VCTIP.EXE";
        assert!(!telemetry_only(1, tip, Some("cargo.exe")));
        assert!(!telemetry_only(1, "helper.exe", link));
        assert!(!telemetry_only(2, tip, link));
        assert!(!telemetry_only(1, tip, None));
        assert!(!telemetry_only(0, tip, link));
        assert!(telemetry_only(1, tip, link));
    }
}
