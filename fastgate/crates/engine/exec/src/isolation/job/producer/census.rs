//! How a Job unit's producers are shown retired: the kernel's count of the Job's live processes
//! must reach zero after the leader ended. A count above zero after the bounded wait is a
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

/// One extra window after the ordinary grace for a verified installed
/// uploader whose linker was missed. No change in membership restarts it.
const UPLOADER_WAIT: Duration = Duration::from_secs(20);

/// A pinned member's check that it is still the same lone process.
pub(crate) type Pending = Box<dyn Fn() -> bool>;

/// Retires a Job whose live processes `active` counts, ending it with `kill` when the count stays
/// above zero past `grace`, and waiting up to `after_kill` for the ended Job to count none.
pub(crate) fn retire(
    active: &mut dyn FnMut() -> Result<u32, String>,
    kill: &mut dyn FnMut() -> Result<(), String>,
    grace: Duration,
    after_kill: Duration,
    lone: &mut dyn FnMut() -> Option<Pending>,
) -> Retired {
    match empty_within(active, grace, lone, UPLOADER_WAIT) {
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
    match empty_within(active, after_kill, &mut || None, Duration::ZERO) {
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

/// A drop to one member is a new opportunity to verify a linker child.
/// A pending uploader may get more time, never a clean result on its own.
fn empty_within(
    active: &mut dyn FnMut() -> Result<u32, String>,
    within: Duration,
    lone: &mut dyn FnMut() -> Option<Pending>,
    extra: Duration,
) -> Result<bool, String> {
    let end = Instant::now() + within;
    let mut was_one = false;
    let mut pending = None;
    loop {
        let count = active()?;
        if count == 0 {
            return Ok(true);
        }
        if count == 1 && !was_one {
            pending = lone();
        }
        was_one = count == 1;
        let now = Instant::now();
        let deadline = if now < end {
            end
        } else if now < end + extra && was_one && pending.as_ref().is_some_and(|same| same()) {
            end + extra
        } else {
            // The member can leave during the handle check.
            return Ok(active()? == 0);
        };
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()).min(POLL));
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
        let retired = retire(&mut active, &mut kill, short, short, &mut || None);
        (retired, kills.get())
    }

    #[test]
    fn the_linker_proof_is_tried_when_other_members_have_gone() {
        let checks = Cell::new(0);
        let mut counts = [2, 1, 1, 2, 1, 0].into_iter();
        let result = retire(
            &mut || Ok(counts.next().unwrap()),
            &mut || panic!("the Job drained"),
            Duration::from_secs(1),
            Duration::ZERO,
            &mut || {
                checks.set(checks.get() + 1);
                None
            },
        );
        assert_eq!(result.retire, Retire::Clean);
        assert_eq!(checks.get(), 2, "check once on each transition to one");
    }

    #[test]
    fn the_extra_wait_can_only_finish_clean_at_an_observed_zero() {
        let mut counts = [1, 1, 0].into_iter();
        let mut eligible = || Some(Box::new(|| true) as Pending);
        let result = empty_within(
            &mut || Ok(counts.next().unwrap()),
            Duration::ZERO,
            &mut eligible,
            Duration::from_secs(1),
        );
        assert_eq!(result, Ok(true));
        assert_eq!(counts.next(), None);
    }

    #[test]
    fn the_wait_does_not_follow_a_replacement_or_an_additional_member() {
        for next in [1, 2] {
            let mut counts = [1, next].into_iter();
            let checks = std::rc::Rc::new(Cell::new(0));
            let mut candidate = || {
                let seen = checks.clone();
                Some(Box::new(move || {
                    let n = seen.get();
                    seen.set(n + 1);
                    n == 0
                }) as Pending)
            };
            let result = empty_within(
                &mut || Ok(counts.next().unwrap_or(next)),
                Duration::ZERO,
                &mut candidate,
                Duration::from_secs(1),
            );
            assert_eq!(result, Ok(false));
            assert_eq!(counts.next(), None);
            assert_eq!(checks.get(), if next == 1 { 2 } else { 1 });
        }
    }

    #[test]
    fn even_an_eligible_survivor_has_a_deadline_and_an_unreadable_count_refuses() {
        let mut candidate = || Some(Box::new(|| true) as Pending);
        let short = Duration::from_millis(15);
        assert_eq!(
            empty_within(&mut || Ok(1), Duration::ZERO, &mut candidate, short),
            Ok(false)
        );
        let mut counts = [Ok(1), Err("lost count".to_owned())].into_iter();
        assert_eq!(
            empty_within(
                &mut || counts.next().unwrap(),
                Duration::ZERO,
                &mut candidate,
                Duration::from_secs(1)
            ),
            Err("lost count".to_owned())
        );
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

/// Extra time is only for the installed uploader when the linker
/// handle was missed. It never authorizes ending a process.
#[cfg(any(windows, test))]
pub(crate) fn may_wait(image: &str, installed: bool, has_linker: bool) -> bool {
    !has_linker && installed && image.eq_ignore_ascii_case("vctip.exe")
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
    fn waiting_requires_the_installed_uploader_and_incomplete_parent_evidence() {
        assert!(may_wait("VCTIP.EXE", true, false));
        assert!(!may_wait("vctip.exe", false, false));
        assert!(!may_wait("helper.exe", true, false));
        assert!(!may_wait("vctip.exe", true, true));
    }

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
