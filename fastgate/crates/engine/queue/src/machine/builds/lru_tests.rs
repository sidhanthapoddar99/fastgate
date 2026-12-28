use super::*;

/// Pause a legacy removal to exercise the bounded admission path.
pub(super) fn stall(stall: Option<disk::EvictionStall>) {
    if let Some((entered, resume)) = stall {
        let _ = entered.send(());
        let _ = resume.recv();
    }
}
