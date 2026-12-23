//! Retiring a producer's process tree under this process as its subreaper, keeping observation
//! faults through cleanup.

use super::tree;
use crate::isolation::poll;
use crate::process::Retire;
use std::time::Duration;

const KILL_WAIT: Duration = Duration::from_secs(5);

/// Waits up to `grace` for the tree to end, then kills it. `look` gets what still runs at each poll
/// of that wait.
pub(crate) fn tree(
    grace: Duration,
    release: impl FnOnce(),
    mut look: impl FnMut(&[tree::Live]),
) -> (Retire, Option<String>) {
    tree_with(
        grace,
        release,
        || {
            let seen = tree::leftovers();
            look(&seen.0);
            seen
        },
        |observed, fault| {
            crate::process::owned::kill_children();
            tree::kill_seen(observed, fault);
        },
        tree::no_children,
        kill_adopted,
    )
}

fn tree_with(
    grace: Duration,
    release: impl FnOnce(),
    mut scan: impl FnMut() -> (Vec<tree::Live>, Option<String>),
    mut signal_groups: impl FnMut(&[tree::Live], &mut Option<String>),
    mut no_children: impl FnMut() -> Result<bool, String>,
    kill_remaining: impl FnOnce(&mut Option<String>) -> bool,
) -> (Retire, Option<String>) {
    let mut release = Some(release);
    let mut fault = None;
    let mut read_failed = false;
    let clean = poll::wait(grace, || {
        let (live, error) = scan();
        if let Some(why) = error {
            fault.get_or_insert(why);
            read_failed = true;
            signal_groups(&live, &mut fault);
            return true; // Start the kill passes now, including the known groups.
        }
        if !live.is_empty() {
            return false;
        }
        if let Some(release) = release.take() {
            release();
        }
        observe(no_children(), &mut fault)
    });
    if clean && !read_failed {
        return (Retire::Clean, fault);
    }
    signal_groups(&[], &mut fault);
    if let Some(release) = release.take() {
        release();
    }
    let gone = kill_remaining(&mut fault);
    (
        if gone {
            Retire::Killed
        } else {
            Retire::Unknown
        },
        fault,
    )
}

pub(crate) fn kill_adopted(fault: &mut Option<String>) -> bool {
    kill_adopted_with(fault, || {})
}

/// As [`kill_adopted`], calling `each_round` before each look at the tree.
pub(crate) fn kill_adopted_with(fault: &mut Option<String>, mut each_round: impl FnMut()) -> bool {
    poll::wait(KILL_WAIT, || {
        each_round();
        let (left, error) = tree::leftovers();
        if let Some(why) = error {
            fault.get_or_insert(why);
        }
        tree::kill_seen(&left, fault);
        observe(tree::no_children(), fault)
    })
}

/// A probe's answer, with its error kept as the first fault and read as not done.
pub(crate) fn observe(value: Result<bool, String>, fault: &mut Option<String>) -> bool {
    match value {
        Ok(value) => value,
        Err(why) => {
            fault.get_or_insert(why);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn an_empty_scan_cannot_prove_a_subreaper_has_no_children() {
        let released = Cell::new(false);
        let checked = Cell::new(false);
        let signalled = Cell::new(false);
        let (retired, fault) = tree_with(
            Duration::ZERO,
            || released.set(true),
            || (Vec::new(), None),
            |_, _| signalled.set(true),
            || {
                assert!(released.get());
                checked.set(true);
                Ok(false)
            },
            |_| true,
        );
        assert_eq!(retired, Retire::Killed);
        assert_eq!(fault, None);
        assert!(checked.get() && signalled.get());
    }

    #[test]
    fn a_scan_error_keeps_the_fault_and_still_signals_the_known_groups() {
        let signalled = Cell::new(false);
        let released = Cell::new(false);
        let result = tree_with(
            Duration::ZERO,
            || released.set(true),
            || {
                (
                    vec![tree::Live { pid: 2, started: 0 }],
                    Some("partial scan".to_owned()),
                )
            },
            |_, _| signalled.set(true),
            || panic!("scan failure goes straight to cleanup"),
            |fault| {
                assert!(signalled.get() && released.get());
                assert_eq!(fault.as_deref(), Some("partial scan"));
                true
            },
        );
        assert_eq!(result, (Retire::Killed, Some("partial scan".into())));
    }
}
