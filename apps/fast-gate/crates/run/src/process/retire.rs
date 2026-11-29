//! How a target's tree ended after its last child: by itself within the grace, killed after it,
//! or unknown, with its slice or, with the guard off, through the process table.

use super::scope::{self, Slice};
use super::{Retire, tree};
use std::time::Duration;

pub(super) fn slice(slice: &Slice, grace: Duration) -> Retire {
    if scope::wait(grace, || slice.retired()) {
        return Retire::Clean;
    }
    slice.kill();
    if scope::wait(Duration::from_secs(5), || slice.retired()) {
        Retire::Killed
    } else {
        Retire::Unknown
    }
}

/// How the tree ended with no slice: clean when a scan finds nothing left within the grace,
/// killed when the kill passes leave nothing, else unknown, as it is whenever the process table
/// cannot be read, because a scan that failed proves nothing ended.
pub(super) fn tree(grace: Duration) -> Retire {
    let mut unreadable = false;
    let clean = scope::wait(grace, || {
        tree::reap();
        match tree::leftovers() {
            Ok(left) => left.is_empty(),
            Err(_) => {
                unreadable = true;
                true
            }
        }
    });
    match (unreadable, clean) {
        (true, _) => Retire::Unknown,
        (false, true) => Retire::Clean,
        (false, false) if tree::kill_all() == Ok(true) => Retire::Killed,
        (false, false) => Retire::Unknown,
    }
}
