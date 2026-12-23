//! Retiring a producer's slice, keeping observation faults through cleanup.

use super::scope::Slice;
use crate::isolation::group::retire::observe;
use crate::isolation::poll;
use crate::process::Retire;
use std::io;
use std::time::{Duration, Instant};

const KILL_WAIT: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(20);

pub fn slice(slice: &Slice, grace: Duration) -> (Retire, Option<String>) {
    slice_reaping(slice, grace, || Ok(()), || ())
}

/// Drain adopted children before polling a guarded subtree. An unreaped process can keep a
/// scope populated even after its own program has exited. `stopping` runs before the slice is
/// stopped, because the manager removes a stopped slice with its counts.
pub fn slice_reaping(
    slice: &Slice,
    grace: Duration,
    sweep: impl FnMut() -> Result<(), String>,
    stopping: impl FnOnce(),
) -> (Retire, Option<String>) {
    slice_with(
        grace,
        KILL_WAIT,
        sweep,
        stopping,
        |end| slice.retired_until(end),
        |end| slice.kill_until(end),
    )
}

fn slice_with(
    grace: Duration,
    kill_wait: Duration,
    mut sweep: impl FnMut() -> Result<(), String>,
    stopping: impl FnOnce(),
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
        // A look that starts just before the grace ends still gets the time of a look.
        poll::wait_until(graceful, POLL, || {
            let now = Instant::now();
            now < graceful && probe(graceful.max(now + LOOK), &mut fault)
        })
    };
    if clean {
        return (Retire::Clean, fault);
    }
    stopping();
    let gone = poll::wait_until(end, POLL, || {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Such a look is one of the wait, and its fault would stand beside the leftover's own.
    #[test]
    fn a_look_that_the_end_of_the_grace_meets_is_no_fault() {
        let killed = std::cell::Cell::new(false);
        let slow_look = |end| {
            std::thread::sleep(Duration::from_millis(60));
            fastgate_base::io_pool::check_time(end)?;
            Ok(killed.get())
        };
        let (grace, kill_wait) = (Duration::from_millis(30), Duration::from_secs(5));
        let kill = |_| {
            killed.set(true);
            Ok(true)
        };
        let ended = slice_with(grace, kill_wait, || Ok(()), || (), slow_look, kill);
        assert_eq!(ended, (Retire::Killed, None));
    }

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
                || (),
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
}
