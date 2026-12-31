//! An internal channel from a queue worker to the foreground that draws its run: each target's
//! start and end and each case's result, one JSON line apiece. It carries observations only. The
//! worker's separate report and exact retirement remain the authority for anything that can
//! affect the verdict.

use super::{Live, seen::Seen};
use fastgate_base::sync::lock;
use fastgate_exec::process::placing;
use fastgate_link::{
    Link,
    events::{Endpoint, EventSink, EventTail},
};
use serde::{Deserialize, Serialize};
use std::io;
use std::sync::{Arc, Mutex};

const VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    version: u32,
    run: String,
    part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seen: Option<Seen>,
    #[serde(default)]
    case_failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    leaf: Option<Leaf>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Leaf {
    pub target: String,
    pub run: fastgate_base::RunId,
    pub peak: Option<u64>,
    pub worker: Option<(u32, u64)>,
}

type ObservePeak = Box<dyn FnMut(Leaf) + Send + Sync + std::panic::UnwindSafe>;

pub(crate) struct Channel<'a> {
    tail: EventTail,
    deliver_seen: Mutex<Box<dyn FnMut(Seen) + Send + 'a>>,
    deliver_failure: Mutex<Box<dyn FnMut() + Send + 'a>>,
    run: String,
    targets: Vec<String>,
    part: Option<String>,
    /// Whether the worker names more of what it runs as it goes.
    names_units: bool,
    peak: Option<ObservePeak>,
}

impl<'a> Channel<'a> {
    pub(crate) fn new(
        live: Option<&Live>,
        run: &str,
        targets: Vec<String>,
        part: Option<String>,
    ) -> Option<Self> {
        Self::on(Link::host(), live, run, targets, part)
    }

    /// A channel on `link` that draws in `live`, if `live` observes.
    pub(crate) fn on(
        link: Link,
        live: Option<&Live>,
        run: &str,
        targets: Vec<String>,
        part: Option<String>,
    ) -> Option<Self> {
        let live = live.filter(|live| live.observes())?.clone();
        let source = run.to_owned();
        Self::local(
            link,
            run,
            targets,
            part,
            move |seen| live.observe(Some(&source), seen),
            || {},
        )
        .ok()
    }

    pub(crate) fn local(
        link: Link,
        run: &str,
        targets: Vec<String>,
        part: Option<String>,
        seen: impl FnMut(Seen) + Send + 'a,
        failure: impl FnMut() + Send + 'a,
    ) -> io::Result<Self> {
        Ok(Self {
            tail: EventTail::create(link)?,
            deliver_seen: Mutex::new(Box::new(seen)),
            deliver_failure: Mutex::new(Box::new(failure)),
            run: run.into(),
            targets,
            part,
            names_units: false,
            peak: None,
        })
    }

    /// The channel of a gate's worker, which finds the units of its own rungs as it goes. It names
    /// each one before it says anything of it.
    pub(crate) fn with_units(mut self) -> Self {
        self.names_units = true;
        self
    }

    pub(crate) fn with_peaks(
        mut self,
        observe: impl FnMut(Leaf) + Send + Sync + std::panic::UnwindSafe + 'static,
    ) -> Self {
        self.peak = Some(Box::new(observe));
        self
    }

    pub(crate) fn address(&self) -> &Endpoint {
        self.tail.endpoint()
    }

    pub(crate) fn observe(mut self, started: &mut fastgate_queue::Started)
    where
        Self: 'static,
    {
        started.observe_command(move |pid, birth| self.read(pid, birth));
    }

    /// Runs `work`, which waits for a worker and calls its argument with the worker at each look.
    /// The channel is read at each look and once more after `work`, because a worker that ends
    /// between two looks leaves what it sent last, such as its target's end, unread.
    pub(crate) fn follow<T>(&mut self, work: impl FnOnce(&mut dyn FnMut(u32, u64)) -> T) -> T {
        let mut worker = None;
        let done = work(&mut |pid, birth| {
            worker = Some((pid, birth));
            self.read(pid, birth);
        });
        if let Some((pid, birth)) = worker {
            self.read(pid, birth);
        }
        done
    }

    /// Reads what the worker sent since the last poll and delivers each whole line. True once
    /// the channel is done: the worker closed it, or sent something it may not.
    fn read(&mut self, pid: u32, birth: u64) -> bool {
        let drained = self.tail.drain((pid, birth));
        for line in &drained.lines {
            if !self.accept_line(line) {
                return true;
            }
        }
        drained.ended
    }

    /// Whether this channel's job may report `seen`: every observation names one of its targets,
    /// and a job for one part reports only that part, because a worker that names another target
    /// or part would move the foreground's view of work it does not run.
    fn owns(&self, seen: &Seen) -> bool {
        let owned = |target: &str| self.targets.iter().any(|t| t == target);
        let in_part = |part: Option<&String>| self.part.is_none() || part == self.part.as_ref();
        match seen {
            Seen::Case(case) => {
                owned(&case.target)
                    && in_part(case.part.as_ref())
                    && case.failure.as_ref().is_none_or(|f| {
                        f.target == case.target && f.status == fastgate_run::CaseStatus::Failed
                    })
            }
            // The steps are the whole run's, and the model knows only those it planned.
            Seen::Tool { .. } | Seen::Systemd | Seen::Step { .. } => true,
            Seen::Unit { .. } => self.names_units,
            Seen::Start { target, part }
            | Seen::Build { target, part, .. }
            | Seen::Around { target, part }
            | Seen::Tests { target, part, .. }
            | Seen::Waits { target, part, .. }
            | Seen::Waited { target, part, .. } => owned(target) && in_part(part.as_ref()),
            Seen::End { target, .. } => owned(target),
        }
    }

    fn accept_line(&mut self, line: &[u8]) -> bool {
        let Ok(event) = serde_json::from_slice::<Observation>(line) else {
            return false;
        };
        if event.version != VERSION || event.run != self.run || event.part != self.part {
            return false;
        }
        if let Some(leaf) = event.leaf {
            if event.seen.is_some() || event.case_failed || !self.targets.contains(&leaf.target) {
                return false;
            }
            if let Some(peak) = self.peak.as_mut() {
                peak(leaf);
            }
            return true;
        }
        match (event.seen, event.case_failed) {
            (Some(seen), false) if self.owns(&seen) => {
                if let Seen::Unit { name, .. } = &seen
                    && !self.targets.contains(name)
                {
                    self.targets.push(name.clone());
                }
                (self
                    .deliver_seen
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner))(seen)
            }
            (None, true) => (self
                .deliver_failure
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner))(),
            _ => return false,
        }
        true
    }
}

/// The worker's end. It never blocks the run: what the foreground has not taken yet waits in a
/// bounded buffer.
pub(crate) struct Client {
    sink: Arc<Mutex<EventSink>>,
    peaks_only: bool,
    run: String,
    part: Option<String>,
}

impl Client {
    pub(crate) fn coordinator(address: &Endpoint, run: &str, peaks_only: bool) -> Option<Self> {
        Self::connect(address, run, None, peaks_only)
    }

    /// The worker connects after it verifies its lease.
    pub(crate) fn open(address: &Endpoint, run: &str, part: Option<&str>) -> Option<Self> {
        Self::connect(address, run, part, false)
    }

    fn connect(
        address: &Endpoint,
        run: &str,
        part: Option<&str>,
        peaks_only: bool,
    ) -> Option<Self> {
        let client = Self {
            peaks_only,
            sink: Arc::new(Mutex::new(EventSink::open(address)?)),
            run: run.into(),
            part: part.map(str::to_owned),
        };
        if peaks_only {
            return Some(client);
        }
        // Whichever thread of the worker waits, nobody else can say it meanwhile. Only the client
        // itself holds the sink, because its end sends the rest and closes the channel.
        let (sink, run, part) = (
            Arc::downgrade(&client.sink),
            client.run.clone(),
            client.part.clone(),
        );
        placing::on_long_wait(move || {
            if let Some(sink) = sink.upgrade() {
                let (run, part) = (run.clone(), part.clone());
                Self {
                    sink,
                    run,
                    part,
                    peaks_only,
                }
                .send(Seen::Systemd);
            }
        });
        Some(client)
    }

    pub(crate) fn send(&mut self, seen: Seen) {
        if !self.peaks_only {
            self.observation(Some(seen), None)
        }
    }

    pub(crate) fn leaf(
        &mut self,
        job: &crate::frame::TargetJob,
        worker: Option<(u32, u64)>,
        peak: Option<u64>,
    ) {
        let leaf = Leaf {
            target: job.target.clone(),
            run: job.run.clone(),
            worker,
            peak,
        };
        self.observation(None, Some(leaf))
    }

    fn observation(&self, seen: Option<Seen>, leaf: Option<Leaf>) {
        let event = Observation {
            version: VERSION,
            run: self.run.clone(),
            part: self.part.clone(),
            seen,
            leaf,
            case_failed: false,
        };
        if let Ok(bytes) = serde_json::to_vec(&event) {
            lock(&self.sink).send(&bytes);
        }
    }

    /// A verified case failure fences later dispatch, so it must be delivered or reported.
    pub(crate) fn case_failed(&mut self) -> io::Result<()> {
        let event = Observation {
            version: VERSION,
            run: self.run.clone(),
            part: self.part.clone(),
            seen: None,
            case_failed: true,
            leaf: None,
        };
        lock(&self.sink).deliver(&serde_json::to_vec(&event)?)
    }
}

/// The way on to the foreground for all that a gate's worker does: its own checks, each on its
/// thread, and the runs that it starts, which send what they see to this process.
pub(crate) struct Relay(Mutex<Client>);

impl Relay {
    pub(crate) fn open(address: &Endpoint, run: &str) -> Option<Self> {
        Client::open(address, run, None).map(|client| Self(Mutex::new(client)))
    }

    /// For the units of `rung`, or without one for the targets of the tests.
    pub(crate) fn on(&self, rung: Option<&'static str>) -> Tells<'_> {
        Tells { relay: self, rung }
    }
}

/// The relay, for what one rung of the gate runs.
#[derive(Clone, Copy)]
pub(crate) struct Tells<'a> {
    relay: &'a Relay,
    rung: Option<&'static str>,
}

impl Tells<'_> {
    pub(crate) fn send(self, seen: Seen) {
        lock(&self.relay.0).send(seen);
    }

    /// These are left to run. The foreground planned the targets of the tests itself.
    pub(crate) fn left<'n>(self, names: impl Iterator<Item = &'n str>) {
        let Some(rung) = self.rung else { return };
        for name in names {
            self.send(Seen::Unit {
                rung: rung.to_owned(),
                name: name.to_owned(),
            });
        }
    }

    /// Stored passes answer these `targets`. Of a unit that they answer nobody was told.
    pub(crate) fn answered<'n>(self, targets: impl Iterator<Item = &'n String>) {
        if self.rung.is_none() {
            targets.for_each(|name| self.send(Seen::reused(name)));
        }
    }
}

#[cfg(test)]
mod tests;
