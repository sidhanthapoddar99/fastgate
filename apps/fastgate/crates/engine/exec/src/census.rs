//! What unreadable processes mean for a Darwin retirement census.
//!
//! Darwin cannot read the BSD record of a zombie, yet the zombie still answers a null
//! signal. It does keep the zombie's resource usage record, with its exit time stamped. The
//! supervisor also keeps its exited group leader unreaped on purpose, so the group number
//! cannot be reused, which makes that leader unreadable for the rest of the run.

/// How a null signal to a process whose BSD record could not be read was answered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NullSignal {
    Delivered,
    NoProcess,
    Refused,
}

/// What a process whose BSD record could not be read is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Unread {
    /// No process holds the identifier.
    Gone,
    /// A zombie: the kernel stamped its exit, so it runs nothing more.
    Exited,
    /// Nothing proves it ended, so it may still be working.
    Unknown,
}

/// Decide from the null signal and the exit time in the usage record, when one was read.
/// Only a delivered signal with a stamped exit proves a zombie, because a refused signal or a
/// missing record says nothing about whether the process still runs.
pub(crate) fn unread_record(signal: NullSignal, exit_stamp: Option<u64>) -> Unread {
    match (signal, exit_stamp) {
        (NullSignal::NoProcess, _) => Unread::Gone,
        (NullSignal::Delivered, Some(stamp)) if stamp != 0 => Unread::Exited,
        _ => Unread::Unknown,
    }
}

/// The group leader as the supervisor holds it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Leader {
    pub(crate) pid: u32,
    /// The supervisor saw the leader exit through a wait that did not reap it, and still
    /// holds it, so the identifier cannot name another process.
    pub(crate) exited_unreaped: bool,
}

/// Whether the group members and observed descendants that stayed `Unknown` leave the
/// census incomplete.
///
/// Only the held leader that is known to have exited counts as ended without its record.
/// Every other unknown process stays a gap, because a wrong proof of retirement would free
/// the run's room while its work still runs.
pub(crate) fn unread_leaves_gap(unread: &[u32], leader: Leader) -> bool {
    unread
        .iter()
        .any(|pid| *pid != leader.pid || !leader.exited_unreaped)
}

#[cfg(test)]
mod tests {
    use super::{Leader, NullSignal, Unread, unread_leaves_gap, unread_record};

    const LEADER: u32 = 4100;
    const MEMBER: u32 = 4101;

    fn leader(exited_unreaped: bool) -> Leader {
        Leader {
            pid: LEADER,
            exited_unreaped,
        }
    }

    #[test]
    fn a_census_that_read_everything_has_no_gap() {
        assert!(!unread_leaves_gap(&[], leader(true)));
        assert!(!unread_leaves_gap(&[], leader(false)));
    }

    #[test]
    fn the_held_exited_leader_counts_as_ended() {
        assert!(!unread_leaves_gap(&[LEADER], leader(true)));
    }

    #[test]
    fn a_leader_not_known_to_have_exited_stays_a_gap() {
        assert!(unread_leaves_gap(&[LEADER], leader(false)));
    }

    #[test]
    fn another_member_stays_a_gap_after_the_leader_exits() {
        assert!(unread_leaves_gap(&[MEMBER], leader(true)));
        assert!(unread_leaves_gap(&[LEADER, MEMBER], leader(true)));
        assert!(unread_leaves_gap(&[MEMBER, LEADER], leader(true)));
    }

    #[test]
    fn a_process_that_no_signal_reaches_is_gone() {
        assert_eq!(unread_record(NullSignal::NoProcess, None), Unread::Gone);
        assert_eq!(unread_record(NullSignal::NoProcess, Some(9)), Unread::Gone);
    }

    #[test]
    fn only_a_stamped_exit_proves_a_zombie() {
        assert_eq!(
            unread_record(NullSignal::Delivered, Some(9)),
            Unread::Exited
        );
        assert_eq!(
            unread_record(NullSignal::Delivered, Some(0)),
            Unread::Unknown
        );
        assert_eq!(unread_record(NullSignal::Delivered, None), Unread::Unknown);
    }

    #[test]
    fn a_refused_signal_proves_nothing() {
        assert_eq!(unread_record(NullSignal::Refused, Some(9)), Unread::Unknown);
        assert_eq!(unread_record(NullSignal::Refused, None), Unread::Unknown);
    }
}
