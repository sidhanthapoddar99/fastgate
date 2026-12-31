//! What the queue counted of the machine's cores at each look of a run that wants to start, for the
//! record of that run: the average over its wait, and what the look saw that let it start.

use fastgate_base::widths::{Cores, Kind, Saw, Width, Widths};

/// A number at each look, which holds until the next one.
#[derive(Default)]
struct Mean {
    sum: f64,
    ms: u64,
}

impl Mean {
    fn hold(&mut self, cores: Option<Cores>, ms: u64) {
        if let Some(cores) = cores {
            self.sum += cores.number() * ms as f64;
            self.ms += ms;
        }
    }

    /// `None` when it was not known for a moment.
    fn cores(&self) -> Option<Cores> {
        (self.ms > 0).then(|| Cores::of(self.sum / self.ms as f64))
    }
}

#[derive(Default)]
pub(super) struct Counted {
    last: Option<(u64, Saw)>,
    waited: bool,
    granted: Mean,
    busy: Mean,
    starting: Mean,
    others: Mean,
}

impl Counted {
    /// Notes what the look at `now_ms` counted.
    pub(super) fn look(&mut self, now_ms: u64, saw: Saw) {
        if let Some((since, last)) = self.last.replace((now_ms, saw)) {
            let ms = now_ms.saturating_sub(since);
            self.granted.hold(Some(last.granted), ms);
            self.busy.hold(last.busy, ms);
            self.starting.hold(last.starting, ms);
            self.others.hold(last.others, ms);
        }
    }

    /// The last look made the run wait.
    pub(super) fn waits(&mut self) {
        self.waited = true;
    }

    /// What the record of a run begins with that registered at `came_ms` and that the last look gave
    /// `threads` and `memory_bytes`.
    pub(super) fn started(self, came_ms: u64, (threads, memory_bytes): (u32, u64)) -> Widths {
        let mut widths = Widths::default();
        let average = || {
            Some(Saw {
                granted: self.granted.cores()?,
                busy: self.busy.cores(),
                starting: self.starting.cores(),
                others: self.others.cores(),
            })
        };
        if self.waited {
            widths.push(Width {
                kind: Kind::Waited,
                at_ms: came_ms,
                threads: 0,
                memory_bytes: 0,
                runner_memory_bytes: None,
                service_memory_bytes: None,
                queue_saw: average(),
            });
        }
        widths.push(Width {
            kind: Kind::Started,
            at_ms: self.last.map_or(came_ms, |(at, _)| at),
            threads,
            memory_bytes,
            runner_memory_bytes: None,
            service_memory_bytes: None,
            queue_saw: self.last.map(|(_, saw)| saw),
        });
        widths
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saw(granted: f64, busy: Option<f64>) -> Saw {
        let [busy, others] = [busy, Some(1.5)].map(|cores| cores.map(Cores::of));
        Saw {
            granted: Cores::of(granted),
            busy,
            starting: Some(Cores::default()),
            others,
        }
    }

    /// Four threads for a tenth of the wait and eight for the rest. The first look measured no time,
    /// so its unknown number is no part of the average.
    #[test]
    fn a_wait_has_the_average_over_its_time_and_the_start_what_let_it_start() {
        let mut counted = Counted::default();
        for (at, seen) in [(1000, saw(4.0, None)), (1100, saw(8.0, Some(6.0)))] {
            counted.look(at, seen);
            counted.waits();
        }
        counted.look(2000, saw(2.0, Some(1.0)));
        let widths = counted.started(990, (6, 1 << 30));
        let [waited, started] = widths.entries[..] else {
            panic!("a wait and a start: {widths:?}");
        };
        assert_eq!((waited.kind, waited.at_ms), (Kind::Waited, 990));
        assert_eq!((waited.threads, waited.memory_bytes), (0, 0));
        assert_eq!(waited.queue_saw, Some(saw(7.6, Some(6.0))));
        assert_eq!((started.kind, started.at_ms), (Kind::Started, 2000));
        assert_eq!((started.threads, started.memory_bytes), (6, 1 << 30));
        assert_eq!(started.queue_saw, Some(saw(2.0, Some(1.0))));
    }

    #[test]
    fn a_run_that_starts_at_its_first_look_has_no_wait() {
        let mut counted = Counted::default();
        counted.look(50, saw(0.0, None));
        let widths = counted.started(40, (8, 1));
        assert_eq!(widths.entries.len(), 1);
        assert_eq!(widths.entries[0].kind, Kind::Started);
    }
}
