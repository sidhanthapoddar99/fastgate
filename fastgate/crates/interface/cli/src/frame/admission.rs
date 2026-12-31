//! The coordinator's admission evidence, copied from the same plan that made it wait.

use super::emit::Printed;
use fastgate_base::RunId;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::schedule::{Reason, Verdict};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const PROGRESS_INTERVAL: Duration = Duration::from_secs(3);
const SAMPLE_LIMIT: usize = 64;

pub(crate) struct Waits {
    started: Instant,
    live: OnceLock<super::events::Live>,
    tickets: Mutex<BTreeMap<String, TicketWait>>,
    /// Reads the queue for the run's own view while it waits, at most once a second.
    place: Mutex<Place>,
    /// Why a run asks for as much memory as it does, when something of an earlier run says so.
    memory: Mutex<BTreeMap<String, String>>,
}

impl std::fmt::Debug for Waits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Waits")
            .field("started", &self.started)
            .finish()
    }
}

#[derive(Default)]
struct Place {
    reader: fastgate_status::wait::WaitReader,
    last: Option<Instant>,
    /// The store, opened at the first read, for the usual times of what holds the machine.
    timings: Option<Option<fastgate_analytics::Reader>>,
}

const PLACE_INTERVAL: Duration = Duration::from_secs(1);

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
    detail: String,
}

impl Waits {
    pub(crate) fn new(live: Option<super::events::Live>) -> Self {
        let waits = Self {
            started: Instant::now(),
            live: OnceLock::new(),
            tickets: Mutex::new(BTreeMap::new()),
            place: Mutex::default(),
            memory: Mutex::default(),
        };
        live.iter().for_each(|live| waits.show_in(live));
        waits
    }

    /// When the command began.
    pub(crate) fn started(&self) -> Instant {
        self.started
    }

    /// From now on the waits go to `live`, the view of a command that has one only once it asks the
    /// queue.
    pub(crate) fn show_in(&self, live: &super::events::Live) {
        let _ = self.live.set(live.clone());
        let live = live.clone();
        fastgate_exec::process::placing::on_long_wait(move || live.systemd());
    }

    /// Every wait of `run` for memory also says `why` it asks for so much.
    pub(crate) fn asks_memory_because(&self, run: &RunId, why: String) {
        lock(&self.memory).insert(run.as_str().to_owned(), why);
    }

    /// `text`, which says why `run` waits, with whose limit it is when the command may use only some
    /// cores, and why it asks for so much when it waits for memory.
    fn told(&self, run: &str, reason: &Reason, mut text: String) -> String {
        if matches!(reason, Reason::Threads { .. } | Reason::Narrow { .. })
            && let Some(cores) = self.live.get().and_then(|live| live.limits().cores)
        {
            text.push_str(&format!("; this command {cores}"));
            return text;
        }
        let memory = matches!(
            reason,
            Reason::Memory { .. }
                | Reason::Floor { .. }
                | Reason::Cgroup { .. }
                | Reason::ShareMemory { .. }
        );
        match lock(&self.memory).get(run).filter(|_| memory) {
            Some(why) => format!("{text}; {why}"),
            None => text,
        }
    }

    /// `fault`, which ended the wait of `run`. When the time ended while it waited for memory, it
    /// also says why the run asks for so much.
    pub(crate) fn not_admitted(&self, run: &RunId, mut fault: Box<Diagnostic>) -> Box<Diagnostic> {
        let last = lock(&self.tickets)
            .get(run.as_str())
            .map(|ticket| ticket.last.reason.clone());
        if fault.code.id == code::COMMAND_NOT_RUN.id
            && let Some(reason) = last
        {
            let cause = std::mem::take(&mut fault.cause);
            fault.cause = self.told(run.as_str(), &reason, cause);
        }
        fault
    }

    /// As [`Waits::observe`], and a run's own view also learns its place in `queue`.
    pub(crate) fn observe_in(
        &self,
        queue: &fastgate_queue::Queue,
        run: &RunId,
        target: &str,
        verdict: &Verdict,
    ) {
        self.observe(run, target, verdict);
        let Some(live) = self.live.get().filter(|live| live.reads_queue()) else {
            return;
        };
        let Verdict::Waits { reason, .. } = verdict else {
            return;
        };
        let mut place = lock(&self.place);
        if place.last.is_some_and(|at| at.elapsed() < PLACE_INTERVAL) {
            return;
        }
        place.last = Some(Instant::now());
        let Place {
            reader, timings, ..
        } = &mut *place;
        let timings = timings.get_or_insert_with(|| {
            fastgate_store::locate().ok().and_then(|home| {
                fastgate_analytics::timings::open_reader_at(&home.path)
                    .ok()
                    .flatten()
            })
        });
        let usual = |project: &str, target: &str| {
            let stats =
                fastgate_analytics::timings::target_stats(timings.as_ref()?, project, target);
            stats.ok().flatten().map(|s| s.p50_ms as u64)
        };
        if let Ok(Some(mut wait)) =
            reader.read(queue, run.as_str(), &usual, fastgate_base::time::now_ms())
        {
            // A run that starts at its next check waits for nothing.
            if wait.place > 0 {
                wait.why = self.told(run.as_str(), reason, wait.why);
            }
            live.queue(wait);
        }
    }

    /// As [`Waits::observe`], for the wait for a build lane, before the run joins the queue. Its
    /// own view hears of each run it waits for once.
    pub(crate) fn observe_lane(&self, run: &RunId, target: &str, reason: Reason) {
        let tickets = lock(&self.tickets);
        let last = tickets.get(run.as_str()).map(|wait| &wait.last.reason);
        let told = last.is_some_and(|last| same_check(last, &reason));
        drop(tickets);
        if let Some(live) = self.live.get().filter(|_| !told) {
            let why = fastgate_schedule::reason::reason_text(&reason);
            live.lane(&self.told(run.as_str(), &reason, why));
        }
        self.observe(run, target, &Verdict::Waits { reason, place: 0 });
    }

    pub(crate) fn observe(&self, run: &RunId, target: &str, verdict: &Verdict) {
        if let Verdict::Waits { reason, place } = verdict {
            self.record(run.as_str(), target, reason, *place, Instant::now());
        }
    }

    fn record(&self, run: &str, target: &str, reason: &Reason, place: usize, now: Instant) {
        let detail = self.told(run, reason, fastgate_schedule::reason::reason_text(reason));
        let sample = Sample {
            elapsed_ms: now.saturating_duration_since(self.started).as_millis() as u64,
            place,
            reason: reason.clone(),
            detail: detail.clone(),
        };
        let stream = self.live.get().filter(|live| live.event_waits());
        let printed = self
            .live
            .get()
            .is_none_or(super::events::Live::prints_waits);
        let (print, changed) = {
            let mut tickets = lock(&self.tickets);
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
        if let Some(stream) = stream {
            if changed {
                stream.wait(run, target, place, &detail);
            }
        } else if print && printed {
            let detail = detail.replace(['\n', '\r'], " ");
            let place = match reason {
                Reason::Lane { .. } => String::new(),
                _ => format!(" (place {place})"),
            };
            let _ = writeln!(
                std::io::stderr().lock(),
                "fastgate: run {run} waiting{place}: {detail}"
            );
        }
    }

    /// Each ticket that waited, with what held it. Null when none did.
    pub(crate) fn evidence(&self) -> serde_json::Value {
        let tickets = lock(&self.tickets);
        if tickets.is_empty() {
            return serde_json::Value::Null;
        }
        serde_json::to_value(&*tickets).expect("admission evidence serializes")
    }

    pub(super) fn attach(&self, json: bool, printed: &mut Printed) {
        let evidence = self.evidence();
        if evidence.is_null() {
            return;
        }
        if json {
            let mut document: serde_json::Value =
                serde_json::from_str(&printed.stdout).expect("a JSON command receipt");
            document["admission_waits"] = evidence;
            printed.stdout =
                serde_json::to_string_pretty(&document).expect("a JSON value serializes") + "\n";
        } else if let Some(document) = &mut printed.run_document {
            document["admission_waits"] = evidence;
        }
    }
}

impl TicketWait {
    fn record(&mut self, sample: Sample, now: Instant) -> (bool, bool) {
        let changed = self.checks == 0
            || self.last.place != sample.place
            || !same_check(&self.last.reason, &sample.reason);
        self.checks += 1;
        let progress = now >= self.next_progress;
        if progress || changed {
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
        (progress, changed)
    }
}

fn same_check(before: &Reason, current: &Reason) -> bool {
    use Reason::*;
    match (before, current) {
        (BehindStarved { run: a }, BehindStarved { run: b })
        | (BehindAlone { run: a }, BehindAlone { run: b }) => a == b,
        (Lane { run: a, .. }, Lane { run: b, .. }) => a == b,
        (Slot { name: a, .. }, Slot { name: b, .. }) => a == b,
        (Damaged { run: a }, Damaged { run: b }) => a == b,
        (Threads { outside: a, .. }, Threads { outside: b, .. }) => a.is_some() == b.is_some(),
        _ => std::mem::discriminant(before) == std::mem::discriminant(current),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_for_memory_says_what_an_earlier_run_asks_it_for() {
        let run = RunId::new("next").unwrap();
        let waits = Waits::new(None);
        waits.asks_memory_because(&run, "an earlier run was stopped".into());
        let reasons = [
            (Reason::Memory { need: 2, free: 1 }, true),
            (
                Reason::Threads {
                    need: 2,
                    free: 1,
                    outside: None,
                },
                false,
            ),
        ];
        for (reason, told) in reasons {
            waits.observe(&run, "t", &Verdict::Waits { reason, place: 1 });
            let evidence = waits.evidence();
            let detail = evidence["next"]["last"]["detail"].as_str().unwrap();
            assert_eq!(detail.contains("; an earlier run was stopped"), told);
            // So does the error when its time ends in that wait, and no other error.
            for (code, says) in [(&code::COMMAND_NOT_RUN, told), (&code::CANCELLED, false)] {
                let end = waits.not_admitted(&run, Diagnostic::error(code, "it ended").boxed());
                let why = "it ended; an earlier run was stopped";
                assert_eq!(end.cause, if says { why } else { "it ended" });
            }
        }
    }

    /// The first look has no measured load yet, so the cause comes with a later one.
    #[test]
    fn a_wait_whose_cause_is_found_later_is_told_again() {
        let outside = fastgate_schedule::schedule::Outside {
            cores: 32,
            others: 30,
            runs: 2,
        };
        let threads = |outside| Reason::Threads {
            need: 1,
            free: 0,
            outside,
        };
        assert!(same_check(&threads(None), &threads(None)));
        assert!(!same_check(&threads(None), &threads(Some(outside))));
        let more = fastgate_schedule::schedule::Outside {
            others: 31,
            ..outside
        };
        assert!(same_check(&threads(Some(outside)), &threads(Some(more))));
    }
}
