//! A worker's exit can vouch for a report only after its whole tree retired cleanly.

use fastgate_queue::Ended;

/// The queue stops lingering processes before returning. A forced cleanup disqualifies
/// the report even though the processes are now gone.
pub(in crate::commands) fn queued(ended: &Ended, left: usize) -> Option<u8> {
    let Ended::Exited(status) = ended else {
        return None;
    };
    if left != 0 {
        return None;
    }
    status.code()?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clean_worker_exit_can_back_a_report() {
        let status = std::process::ExitStatus::default();
        assert_eq!(queued(&Ended::Exited(status), 0), Some(0));
        assert_eq!(queued(&Ended::Exited(status), 1), None);
        assert_eq!(queued(&Ended::Cancelled(Some(status)), 0), None);
        assert_eq!(queued(&Ended::NotRun("refused".into()), 0), None);
        assert_eq!(queued(&Ended::Retired("stopped".into()), 0), None);
    }
}
