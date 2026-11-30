//! Dispatch and verify retirement through the verified cgroup and its invocation.

use crate::bounded_io;
use fast_gate_process::{cgroup, process::scope::retire_invocation};
use rustix::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn pinned(group: OwnedFd, invocation: &str, deadline: Instant, wait: bool) -> bool {
    let group = Arc::new(group);
    if gone(&group) {
        return true;
    }
    if retire_invocation(invocation, deadline).is_err() {
        return false;
    }
    if !wait {
        return gone(&group);
    }
    loop {
        if gone(&group) {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

fn gone(group: &Arc<OwnedFd>) -> bool {
    let group = Arc::clone(group);
    bounded_io::with_deadline(move || Ok(cgroup::unlinked(&group))).unwrap_or(false)
}
