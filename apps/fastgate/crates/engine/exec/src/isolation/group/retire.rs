//! Retiring a producer while keeping observation faults through cleanup.

use super::tree;
use crate::isolation::systemd::scope::{self, Slice};
use crate::process::Retire;
use std::io;
use std::time::{Duration, Instant};

const KILL_WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

pub fn slice(slice: &Slice, grace: Duration) -> (Retire, Option<String>) {
    slice_reaping(slice, grace, || Ok(()))
}

/// Drain adopted children before polling a guarded subtree. An unreaped process can keep a
/// scope populated even after its own program has exited.
pub fn slice_reaping(
    slice: &Slice,
    grace: Duration,
    sweep: impl FnMut() -> Result<(), String>,
) -> (Retire, Option<String>) {
    slice_with(
        grace,
        KILL_WAIT,
        sweep,
        |end| slice.retired_until(end),
        |end| slice.kill_until(end),
    )
}

fn slice_with(
    grace: Duration,
    kill_wait: Duration,
    mut sweep: impl FnMut() -> Result<(), String>,
    retired: impl Fn(Instant) -> io::Result<bool>,
    kill: impl Fn(Instant) -> io::Result<bool>,
) -> (Retire, Option<String>) {
    let mut fault = None;
    let graceful = Instant::now() + grace;
    let end = graceful + kill_wait;
    let mut probe = |at, fault: &mut Option<String>| {
        if let Err(why) = sweep() {
            fault.get_or_insert(why);
        }
        observe(retired(at).map_err(|e| e.to_string()), fault)
    };
    let clean = if grace.is_zero() {
        probe(end, &mut fault)
    } else {
        scope::wait_until(graceful, POLL, || {
            Instant::now() < graceful && probe(graceful, &mut fault)
        })
    };
    if clean {
        return (Retire::Clean, fault);
    }
    let gone = scope::wait_until(end, POLL, || {
        if Instant::now() >= end {
            return false;
        }
        let _ = observe(
            kill(end).map_err(|e| format!("could not kill the cgroup: {e}")),
            &mut fault,
        );
        Instant::now() < end && probe(end, &mut fault)
    });
    (
        if gone {
            Retire::Killed
        } else {
            Retire::Unknown
        },
        fault,
    )
}

pub(crate) fn kill_capture(pid: i32, slice: &Slice) {
    slice.kill();
    crate::process::owned::kill_child(pid);
}

fn observe(value: Result<bool, String>, fault: &mut Option<String>) -> bool {
    match value {
        Ok(value) => value,
        Err(why) => {
            fault.get_or_insert(why);
            false
        }
    }
}

pub fn tree(grace: Duration, release: impl FnOnce()) -> (Retire, Option<String>) {
    tree_with(
        grace,
        release,
        tree::leftovers,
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
    let clean = scope::wait(grace, || {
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
    scope::wait(KILL_WAIT, || {
        let (left, error) = tree::leftovers();
        if let Some(why) = error {
            fault.get_or_insert(why);
        }
        tree::kill_seen(&left, fault);
        observe(tree::no_children(), fault)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn blocked_cgroup_reads_and_writes_leave_retirement_unknown_at_the_deadline() {
        for block_read in [true, false] {
            let (started, seen) = std::sync::mpsc::channel();
            let (release, wait) = std::sync::mpsc::channel();
            let work = std::cell::RefCell::new(Some((started, wait)));
            let blocked = |deadline| {
                let (started, wait) = work.borrow_mut().take().expect("one blocked operation");
                crate::isolation::systemd::cgroup::within(deadline, move || {
                    started.send(()).expect("record blocked operation");
                    let _ = wait.recv_timeout(Duration::from_secs(3));
                    Ok(true)
                })
            };
            let began = Instant::now();
            let result = slice_with(
                Duration::ZERO,
                Duration::from_millis(200),
                || Ok(()),
                |end| {
                    fastgate_base::io_pool::check_time(end)?;
                    if block_read { blocked(end) } else { Ok(false) }
                },
                |end| {
                    fastgate_base::io_pool::check_time(end)?;
                    assert!(!block_read);
                    blocked(end)
                },
            );
            let wall = began.elapsed();
            seen.try_recv().expect("kernel operation was entered");
            release.send(()).expect("worker is still blocked");
            assert!(wall < Duration::from_secs(2), "{wall:?}");
            assert_eq!(result.0, Retire::Unknown);
            assert!(result.1.is_some_and(|why| why.contains("deadline elapsed")));
        }
    }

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
