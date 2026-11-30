//! A provisional capture yields when its cap prevents an older sealed snapshot from draining.

use crate::model::Registration;
use serde::{Deserialize, Serialize};

/// Only unfinished drain steps that can proceed when their temporary claims become available
/// enter this check. The caller accounts for all other durable debits in the same memory pool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrainNeed {
    pub job: Registration,
    pub sealed_order: u64,
    /// Working RAM beyond the allowances the drain step already owns.
    pub memory: u64,
}

/// The reservation goes from charged capture bytes to working room for one older job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureYield {
    capture: Registration,
    cap: u64,
    drain: DrainNeed,
    phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    Yielding,
    WaitingForDrain,
    Released,
}

/// Evidence from the ledger, checked in the same admission transaction as the transition.
pub enum Move<'a> {
    /// The exact capture's process tree and snapshot directory are both gone.
    Removed(&'a Registration),
    /// The exact drain step has a recorded grant or a verified terminal outcome.
    DrainSettled(&'a Registration),
}

impl CaptureYield {
    /// Identify an older drain step that the provisional cap would strand. The caller provides
    /// the room left after other durable commitments, before charging this capture.
    pub fn begin(
        capture: Registration,
        order: u64,
        cap: u64,
        room_without_capture: u64,
        older: &[DrainNeed],
    ) -> Option<Self> {
        let room_with_capture = room_without_capture.saturating_sub(cap);
        let drain = older
            .iter()
            .filter(|d| d.sealed_order < order)
            .filter(|d| d.memory > room_with_capture && d.memory <= room_without_capture)
            .min_by_key(|d| (d.sealed_order, &d.job))?
            .clone();
        Some(Self {
            capture,
            cap,
            drain,
            phase: Phase::Yielding,
        })
    }

    /// Returns the working room for this candidate after the capture and its reservation.
    /// `room_without_capture` already subtracts the sealed snapshot and other outstanding claims.
    /// The drain consumes the reservation through the ordinary CPU, slot, lock and RAM checks.
    pub fn memory_for(&self, candidate: &Registration, room_without_capture: u64) -> u64 {
        let protected = match self.phase {
            Phase::Yielding if *candidate == self.drain.job => return 0,
            Phase::Yielding => self.cap.max(self.drain.memory),
            Phase::WaitingForDrain if *candidate == self.drain.job => 0,
            Phase::WaitingForDrain => self.drain.memory,
            Phase::Released => 0,
        };
        room_without_capture.saturating_sub(protected)
    }

    pub fn charged_capture(&self) -> u64 {
        match self.phase {
            Phase::Yielding => self.cap,
            Phase::WaitingForDrain | Phase::Released => 0,
        }
    }

    pub fn protected_job(&self) -> Option<&Registration> {
        match self.phase {
            Phase::Yielding | Phase::WaitingForDrain => Some(&self.drain.job),
            Phase::Released => None,
        }
    }

    /// Refuse stale evidence and moves made out of order.
    pub fn advance(&mut self, event: Move<'_>) -> bool {
        let next = match (self.phase, event) {
            (Phase::Yielding, Move::Removed(capture)) if *capture == self.capture => {
                Phase::WaitingForDrain
            }
            (Phase::WaitingForDrain, Move::DrainSettled(job)) if *job == self.drain.job => {
                Phase::Released
            }
            _ => return false,
        };
        self.phase = next;
        true
    }

    /// The invocation must still be open. Its retry then follows the ordinary grant path.
    pub fn can_retry(&self, now_ms: u64, deadline_ms: u64) -> bool {
        self.phase == Phase::Released && now_ms < deadline_ms
    }
}
