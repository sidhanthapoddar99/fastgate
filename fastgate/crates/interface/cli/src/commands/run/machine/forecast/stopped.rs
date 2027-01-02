//! What a run that was stopped at its own memory limit means for the next one, and for the run or the
//! gate that runs in its place. Both follow one rule: more memory as long as there is more to have, and fewer
//! threads only once the run had about all that its limits allow.

use crate::commands::open_ends::Extras;
use crate::frame::spec::Failure;
use fastgate_base::format::bytes;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::history::WorkloadHistory;
use fastgate_queue::{Finished, Lease, Queue, known_for, worth_waiting};
use fastgate_schedule::Request;
use std::time::Duration;

/// A run that was stopped at its own memory limit, or one that could have been.
pub(in crate::commands) struct Stopped<'a> {
    pub queue: &'a Queue,
    pub asked: &'a Request,
    pub lease: &'a Lease,
    /// What the runs before it showed.
    pub history: Option<&'a WorkloadHistory>,
    /// The most threads that its work can use.
    pub width: u32,
}

/// What a run or a gate asks for that runs in the place of the stopped one. All of the memory is the runner's
/// own, without the services beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::commands) struct Raise {
    /// The memory that the stopped one had.
    pub had: u64,
    pub least: u64,
    pub split: bool,
    /// This repeat gives the working files back to the SSD within the same request.
    pub recipe_on_disk: bool,
    /// The threads that the stopped one had, and the most that this one gets. `None` when it can
    /// have more memory instead.
    pub fewer: Option<(u32, u32)>,
}

impl Stopped<'_> {
    /// The most memory that this run or an earlier one had, and too little of it.
    fn least(&self) -> u64 {
        let earlier = self.history.map_or(0, |history| history.least(u64::MAX));
        self.lease.most_memory().max(earlier)
    }

    /// The most memory that the run may have, and whether that is clearly more than what was too
    /// little.
    fn more(&self) -> Option<(u64, bool)> {
        let most = self.queue.most_memory(self.asked).ok()?;
        // Services beside the runner take their part of what the run may get.
        let least = self.least().saturating_add(self.lease.external_memory());
        Some((most, worth_waiting(least, most)))
    }

    /// Whether extra tests would fit into what its limits allow, after a green run that used `peak`
    /// without them. They can double the tests at once.
    pub(in crate::commands) fn extras_fit(&self, peak: Option<u64>) -> bool {
        let Some(peak) = peak.filter(|_| self.queue.child_memory_budget().is_none()) else {
            return true;
        };
        let doubled = peak.saturating_mul(2);
        let needs = doubled.saturating_add(self.lease.external_memory());
        let most = self.queue.most_memory(self.asked);
        most.map_or(true, |most| worth_waiting(needs, most))
    }

    /// The threads that it used, of those that it had.
    fn threads(&self) -> u32 {
        self.lease.most_threads().min(self.width).max(1)
    }

    fn fewer(&self) -> Option<(u32, u32)> {
        let had = self.threads();
        (had > 1).then_some((had, had / 2))
    }

    /// What the same work gets that runs in its place: at least twice the memory, and at most what
    /// its limits allow, or half the threads. `None` when neither is to be had.
    pub(in crate::commands) fn again(&self) -> Option<Raise> {
        let had = self.lease.most_memory();
        if let Some(least) = self.lease.unsplit {
            return (least > had).then_some(Raise {
                had,
                least,
                split: true,
                recipe_on_disk: false,
                fewer: None,
            });
        }
        let (most, more) = self.more()?;
        if !more {
            let fewer = self.fewer()?;
            return Some(Raise {
                had,
                least: had,
                split: false,
                recipe_on_disk: false,
                fewer: Some(fewer),
            });
        }
        let room = most.saturating_sub(self.lease.external_memory());
        Some(Raise {
            had,
            least: had.saturating_mul(2).min(room),
            split: false,
            recipe_on_disk: false,
            fewer: None,
        })
    }

    /// Records the stop, and says what the next run gets. `None` when the run was not stopped there,
    /// or nothing would change for the next one. `limit` is how long such a run may wait in all.
    pub(in crate::commands) fn teach(
        &self,
        finished: &Finished,
        limit: Duration,
        extras: impl FnOnce() -> Extras,
    ) -> Option<String> {
        if !finished.stopped_at_cap()
            || finished.retry_recipe_on_disk()
            || self.queue.child_memory_budget().is_some()
        {
            return None;
        }
        let (most, more) = self.more()?;
        let lends = self.queue.limits.lends;
        // On one thread it cannot do less at once.
        let all = self.fewer().filter(|_| !more).map(|(had, _)| (had, most));
        // Only replace a cut to the next run's threads. A retry still asks for more
        // memory or fewer threads, even if the stop left a group note.
        let extra = if all.is_some() && self.history.is_some() {
            extras()
        } else {
            Extras::None
        };
        if extra == Extras::Saved {
            let why = "extra tests ran, so the next run tries those groups without extra tests";
            return Some(why.into());
        }
        let recorded = self
            .history
            .is_some_and(|history| history.record_runner_stop(self.lease, lends, all).is_ok());
        if !more {
            let next = self.had_all(recorded);
            return Some(match extra {
                Extras::Unsaved => format!(
                    "extra tests ran but the limit for those groups could not be saved. {next}"
                ),
                _ => next,
            });
        }
        recorded.then(|| {
            // The next run goes by all that earlier ones showed, not by this stop alone.
            let wants = self.history.and_then(WorkloadHistory::wants).unwrap_or(0);
            let most = most.saturating_sub(self.lease.external_memory());
            let waits = known_for(self.queue.limits.starve_after, limit);
            let waits = u64::try_from(waits.as_millis()).unwrap_or(u64::MAX);
            let twice = self.lease.most_memory().saturating_mul(2);
            format!(
                "the next run waits up to {} for {}, and gets {} when that much is free",
                fastgate_base::format::duration(waits),
                bytes(self.least()),
                bytes(twice.max(wants).min(most))
            )
        })
    }

    fn had_all(&self, recorded: bool) -> String {
        let least = self.least();
        let who = match least > self.lease.most_memory() {
            true => "an earlier run",
            false => "the run",
        };
        let more = match self.asked.checkout_cap.memory {
            Some(_) => "A larger `--max-memory` allows it more",
            None => "A smaller `reserve.memory` in `~/.fastgate/fastgate.yaml` allows it more",
        };
        let (next, or) = match self.fewer() {
            Some((had, next)) if recorded => {
                let next = format!(", so the next run gets at most {next} of its {had} threads");
                (next, "")
            }
            Some(_) => {
                let or = ", and `parallel: false` for a check runs its tests one after another";
                (String::new(), or)
            }
            None => Default::default(),
        };
        format!(
            "{who} already had {}, about the most its limits allow{next}. {more}{or}",
            bytes(least)
        )
    }
}

impl Raise {
    pub(in crate::commands::run) fn recipe(had: u64) -> Self {
        Self {
            had,
            least: had,
            split: false,
            recipe_on_disk: true,
            fewer: None,
        }
    }

    /// The line that says so in the report of what runs in its place. `who` was stopped, such as
    /// `the gate`.
    pub(in crate::commands) fn said(&self, who: &str) -> Diagnostic {
        if self.recipe_on_disk {
            return Diagnostic::warning(
                &code::ASKED_ONCE_MORE,
                format!(
                    "{who} reached a memory limit while using the RAM cache. It ran once more with recipe folders on disk."
                ),
            );
        }
        let once_more = match self.fewer {
            Some((had, most)) => format!(
                "about the most its limits allow, so it ran once more on at most {most} of its {had} \
                 threads"
            ),
            None => format!("so it asked once more, for at least {}", bytes(self.least)),
        };
        let had = bytes(self.had);
        Diagnostic::warning(
            &code::ASKED_ONCE_MORE,
            format!("{who} was stopped at its memory limit of {had}, {once_more}"),
        )
    }

    pub(in crate::commands) fn allowed(clean: bool, red: bool, interrupted: bool) -> bool {
        clean && !red && !interrupted
    }

    pub(in crate::commands::run) fn apply(
        self,
        queue: &Queue,
        request: &mut Request,
    ) -> Result<(), Failure> {
        if self.recipe_on_disk {
            return Ok(());
        }
        if let Some((_, most)) = self.fewer {
            request.ask.at_most(most);
        }
        let most = queue.most_memory(request)?;
        let least = self.least.min(most);
        request.ask.memory = request.ask.memory.max(least);
        // The queue may start an ask it sized itself on less, but not at once on less than this.
        if let Some(growth) = &mut request.ask.grow {
            if self.split {
                request.pace = None;
                growth.min_memory = growth.min_memory.max(least);
            }
            let waits = worth_waiting(least, most);
            let known = if waits { least } else { self.had.min(most) };
            growth.known = growth.known.max(known);
        }
        Ok(())
    }
}

/// The most threads that `request` can get.
pub(super) fn width(queue: &Queue, request: &Request) -> Result<u32, Failure> {
    let (threads, _) = queue.stable_capacity(request)?;
    Ok(threads.min(request.ask.threads_max))
}

/// Why `request`, which could get `width` threads, asks for fewer by its `history`.
pub(super) fn narrower(
    history: &WorkloadHistory,
    width: u32,
    request: &Request,
) -> Option<Diagnostic> {
    let stop = history.too_wide()?;
    let most = request.ask.threads_max;
    (most < width).then(|| {
        Diagnostic::warning(
            &code::FEWER_THREADS,
            format!(
                "this run gets at most {most} of {width} threads, because an earlier one on {} was \
                 stopped at its memory limit of {}, about the most its limits allow",
                stop.threads,
                bytes(stop.cap)
            ),
        )
    })
}

#[cfg(test)]
mod tests;
