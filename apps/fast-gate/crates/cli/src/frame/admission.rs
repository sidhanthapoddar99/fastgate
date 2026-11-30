//! The coordinator's admission evidence, copied from the same plan that made it wait.

use super::emit::Printed;
use fast_gate_queue::RunId;
use fast_gate_queue::schedule::{Reason, Verdict};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PROGRESS_INTERVAL: Duration = Duration::from_secs(3);
const SAMPLE_LIMIT: usize = 64;

#[derive(Debug)]
pub struct Waits {
    started: Instant,
    tickets: Mutex<BTreeMap<String, TicketWait>>,
}

#[derive(Debug, Serialize)]
struct TicketWait {
    target: String,
    checks: u64,
    samples: Vec<Sample>,
    last: Sample,
    omitted_samples: u64,
    #[serde(skip)]
    next_progress: Instant,
}

#[derive(Debug, Clone, Serialize)]
struct Sample {
    elapsed_ms: u64,
    place: usize,
    reason: Reason,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            tickets: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Waits {
    pub fn observe(&self, run: &RunId, target: &str, verdict: &Verdict) {
        if let Verdict::Waits { reason, place } = verdict {
            self.record(run.as_str(), target, reason, *place, Instant::now());
        }
    }

    fn record(&self, run: &str, target: &str, reason: &Reason, place: usize, now: Instant) {
        let sample = Sample {
            elapsed_ms: now.saturating_duration_since(self.started).as_millis() as u64,
            place,
            reason: reason.clone(),
        };
        let print = {
            let mut tickets = self
                .tickets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = tickets.entry(run.to_owned()).or_insert_with(|| TicketWait {
                target: target.to_owned(),
                checks: 0,
                samples: Vec::new(),
                last: sample.clone(),
                omitted_samples: 0,
                next_progress: now,
            });
            entry.record(sample, now)
        };
        if print {
            let detail = fast_gate_queue::view::reason_text(reason);
            let detail = detail.replace(['\n', '\r'], " ");
            let _ = writeln!(
                std::io::stderr().lock(),
                "fast-gate: run {run} waiting (place {place}): {detail}"
            );
        }
    }

    pub(super) fn attach(&self, json: bool, printed: &mut Printed) {
        let tickets = self
            .tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !json || tickets.is_empty() {
            return;
        }
        let mut document: serde_json::Value =
            serde_json::from_str(&printed.stdout).expect("a JSON command receipt");
        document["admission_waits"] =
            serde_json::to_value(&*tickets).expect("admission evidence serializes");
        printed.stdout =
            serde_json::to_string_pretty(&document).expect("a JSON value serializes") + "\n";
    }
}

impl TicketWait {
    fn record(&mut self, sample: Sample, now: Instant) -> bool {
        self.checks += 1;
        let progress = now >= self.next_progress;
        if progress || !same_check(&self.last.reason, &sample.reason) {
            if self.samples.len() < SAMPLE_LIMIT {
                self.samples.push(sample.clone());
            } else {
                self.omitted_samples += 1;
            }
        }
        self.last = sample;
        if progress {
            self.next_progress = now + PROGRESS_INTERVAL;
        }
        progress
    }
}

fn same_check(before: &Reason, current: &Reason) -> bool {
    use Reason::*;
    match (before, current) {
        (BehindLock { run: a, name: x }, BehindLock { run: b, name: y }) => a == b && x == y,
        (BehindStarved { run: a }, BehindStarved { run: b })
        | (BehindLanding { run: a }, BehindLanding { run: b })
        | (BehindAlone { run: a }, BehindAlone { run: b }) => a == b,
        (Lock { name: a }, Lock { name: b }) | (Slot { name: a, .. }, Slot { name: b, .. }) => {
            a == b
        }
        (Damaged { run: a }, Damaged { run: b }) => a == b,
        _ => std::mem::discriminant(before) == std::mem::discriminant(current),
    }
}
