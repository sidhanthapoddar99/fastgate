//! Bounds captured bytes across children and separates a tracer's startup diagnostics.

use super::Failed;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;
const STARTUP_DIAGNOSTICS: usize = 8 * 1024;

/// A cumulative allowance charged before any reader retains a chunk.
#[derive(Clone)]
pub struct ByteBudget {
    remaining: Arc<AtomicUsize>,
    attempt: Option<Arc<Mutex<Charges>>>,
}

/// Settles the bytes capture provisionally retained for a tracer's own diagnostics.
#[must_use]
pub struct DiagnosticBudget {
    remaining: Arc<AtomicUsize>,
    attempt: Arc<Mutex<Charges>>,
}

#[derive(Default)]
struct Charges {
    held: usize,
    used_shared: bool,
    closed: bool,
}

impl ByteBudget {
    pub fn new(bytes: usize) -> Self {
        Self {
            remaining: Arc::new(AtomicUsize::new(bytes.min(MAX_OUTPUT))),
            attempt: None,
        }
    }

    /// Holds stderr in a small private allowance before charging it to the shared budget. The
    /// caller settles the held bytes after capture. Stdout uses the shared budget directly.
    pub fn diagnostic_attempt(&self) -> DiagnosticBudget {
        DiagnosticBudget {
            remaining: self.remaining.clone(),
            attempt: Arc::default(),
        }
    }

    pub(in crate::process) fn without_diagnostics(&self) -> Self {
        Self {
            remaining: self.remaining.clone(),
            attempt: None,
        }
    }

    pub(in crate::process) fn charge(&self, bytes: usize) -> bool {
        let Some(attempt) = &self.attempt else {
            return debit(&self.remaining, bytes);
        };
        let mut charges = attempt.lock().unwrap_or_else(|p| p.into_inner());
        if charges.closed {
            return false;
        }
        let held = bytes.min(STARTUP_DIAGNOSTICS - charges.held);
        let shared = bytes - held;
        if shared > 0 && !debit(&self.remaining, shared) {
            return false;
        }
        charges.held += held;
        charges.used_shared |= shared > 0;
        true
    }
}

impl DiagnosticBudget {
    pub fn capture(&self) -> ByteBudget {
        ByteBudget {
            remaining: self.remaining.clone(),
            attempt: Some(self.attempt.clone()),
        }
    }

    /// The tool may have produced these bytes. Every retained byte counts against the allowance.
    pub fn commit(self) -> Result<(), Failed> {
        let mut charges = self.attempt.lock().unwrap_or_else(|p| p.into_inner());
        charges.closed = true;
        debit(&self.remaining, charges.held)
            .then_some(())
            .ok_or_else(|| {
                Failed::Incomplete("tool output exceeded the combined byte limit".into())
            })
    }

    /// Discards confirmed startup diagnostics while they fit entirely in the private allowance.
    /// If stderr borrowed from the shared budget, the caller must settle it as ordinary output.
    pub fn discard(self) -> Result<(), Self> {
        let mut charges = self.attempt.lock().unwrap_or_else(|p| p.into_inner());
        if charges.used_shared {
            drop(charges);
            return Err(self);
        }
        charges.closed = true;
        Ok(())
    }
}

fn debit(remaining: &AtomicUsize, bytes: usize) -> bool {
    remaining
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
            left.checked_sub(bytes)
        })
        .is_ok()
}

impl From<usize> for ByteBudget {
    fn from(bytes: usize) -> Self {
        Self::new(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_diagnostic_leaves_the_full_shared_budget_for_another_capture() {
        exact_payload_while_diagnostic_pending(4);
    }

    #[test]
    fn a_pending_diagnostic_preserves_room_for_payloads_larger_than_the_allowance() {
        exact_payload_while_diagnostic_pending(STARTUP_DIAGNOSTICS + 17);
    }

    fn exact_payload_while_diagnostic_pending(total: usize) {
        let budget = ByteBudget::new(total);
        let tracer = budget.diagnostic_attempt();
        assert!(tracer.capture().charge(1));

        let tool = budget.diagnostic_attempt();
        let capture = tool.capture();
        let first = total.min(STARTUP_DIAGNOSTICS);
        assert!(capture.charge(first));
        if total > first {
            assert!(capture.charge(total - first));
        }
        tool.commit()
            .expect("the payload fits before the diagnostic is discarded");
        assert!(tracer.discard().is_ok());
        assert!(!budget.charge(1));
    }

    #[test]
    fn discarded_diagnostics_leave_the_shared_allowance_intact() {
        let budget = ByteBudget::new(4);
        let attempt = budget.diagnostic_attempt();
        let capture = attempt.capture();
        assert!(capture.charge(STARTUP_DIAGNOSTICS));
        assert!(budget.charge(4));
        assert!(!capture.charge(1));
        assert!(attempt.discard().is_ok());
        assert!(!capture.charge(1));
    }

    #[test]
    fn excess_stderr_cannot_be_discarded_as_diagnostics() {
        let budget = ByteBudget::new(4);
        let attempt = budget.diagnostic_attempt();
        let capture = attempt.capture();
        assert!(capture.charge(STARTUP_DIAGNOSTICS));
        assert!(capture.charge(1));
        let Err(attempt) = attempt.discard() else {
            panic!("the excess was charged to the shared budget");
        };
        assert!(attempt.commit().is_err());
        assert!(budget.charge(3));
    }

    #[test]
    fn provisional_bytes_cannot_pass_the_original_report_limit() {
        let budget = ByteBudget::new(4);
        let attempt = budget.diagnostic_attempt();
        let capture = attempt.capture();
        assert!(capture.charge(3));
        assert!(capture.charge(2));
        assert!(attempt.commit().is_err());
        assert!(!capture.charge(1));
        assert!(budget.charge(4));
    }
}
