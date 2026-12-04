//! What the recorder learned about each native unit: every child the unit started, each closed
//! behind the narrow tracer, joined into one question log. The version probe is its own recorded
//! unit, with its own log and the version it printed. Recording changes no verdict.

mod children;
mod retention;

use children::Children;
use fastgate_observe::{QuestionLog, TRACER, tracer_supported};
use retention::Retention;
use std::collections::{BTreeMap, btree_map::Entry};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Records every child of every unit a run starts. One recording serves units that run side by
/// side, so each child names its unit.
pub struct Recording {
    /// Why no child can be recorded, when the pinned tracer is not there.
    unavailable: Option<String>,
    preserve_inheritance: bool,
    state: Mutex<State>,
}

/// One unit's record, read once its run ended.
#[derive(Debug)]
pub struct UnitRecord {
    /// The version probe, its own recorded unit.
    pub probe: Record,
    /// The version parsed from a successful probe, even if it differed from the pin.
    pub version: Option<String>,
    /// Every other child: listings, preflights, printed configs, Cargo metadata and the check.
    pub check: Record,
}

/// The log of one recorded part of a unit, and what recording it cost.
#[derive(Debug)]
pub struct Record {
    pub log: Log,
    pub cost: Cost,
    /// The first executable path of each completely traced child, before logs are joined.
    pub initial_execs: Vec<PathBuf>,
}

#[derive(Debug)]
pub enum Log {
    /// Every child ran closed under the tracer and gave a complete log. The logs are joined in
    /// the order the children ran, so every order of a later child is above every earlier one.
    Recorded(Box<QuestionLog>),
    /// The recorder could give no complete, unambiguous log, with the reason.
    Refused(String),
    /// A child ran without the tracer, or none ran, with the reason.
    NotRecorded(String),
}

impl Log {
    /// One line for a report: `recorded`, `refused: <reason>` or `not recorded: <reason>`.
    pub fn note(&self) -> String {
        match self {
            Self::Recorded(_) => "recorded".into(),
            Self::Refused(why) => format!("refused: {why}"),
            Self::NotRecorded(why) => format!("not recorded: {why}"),
        }
    }

    /// The joined log, only when every child was recorded whole.
    pub fn recorded(&self) -> Option<&QuestionLog> {
        match self {
            Self::Recorded(log) => Some(log),
            Self::Refused(_) | Self::NotRecorded(_) => None,
        }
    }
}

/// The wall time of a recorded part in this run. Compare with the same unit with recording
/// disabled to measure the added time.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    /// The children that ran, recorded or not.
    pub children: usize,
    /// Child setup, capture, any fallback, and log finalization.
    pub elapsed: Duration,
    /// The part of elapsed time spent reading, retaining and joining completed child logs.
    pub finish: Duration,
}

impl Cost {
    /// One child, launched at `started`, whose log was read from `ended` on when it gave one.
    pub(super) fn of(started: Instant, ended: Option<Instant>) -> Self {
        Self {
            children: 1,
            elapsed: started.elapsed(),
            finish: ended.map_or(Duration::ZERO, |ended| ended.elapsed()),
        }
    }
}

/// Which recorded unit a child belongs to.
#[derive(Clone, Copy)]
pub(crate) struct Target<'a> {
    pub unit: &'a str,
    /// The checkout the unit runs in, which the log is for.
    pub root: &'a Path,
    pub role: Role,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// The tool's version probe.
    Probe,
    /// Any other child of the unit.
    Check,
}

/// One child's contribution to its part.
pub(super) enum Child {
    Recorded(Box<QuestionLog>),
    Refused(String),
    NotRecorded(String),
}

#[derive(Default)]
struct State {
    units: BTreeMap<String, Gathered>,
    retention: Retention,
}

#[derive(Default)]
struct Gathered {
    writers: Writers,
    probe: Children,
    check: Children,
    version: Option<String>,
}

impl Gathered {
    fn duplicate(&mut self, budget: &mut Retention) {
        self.writers.advance(Event::Begin);
        let why = "multiple jobs used the same unit name";
        self.probe.refuse(why, budget);
        self.check.refuse(why, budget);
        self.version = None;
    }
}

/// A name identifies one job until its record is taken. A second job makes the evidence
/// ambiguous, including when the first job already finished and its record is still here.
#[derive(Clone, Copy, Default)]
enum Writers {
    #[default]
    One,
    Finished,
    Duplicate(usize),
}

enum Event {
    Begin,
    End,
}

impl Writers {
    fn advance(&mut self, event: Event) {
        *self = match (*self, event) {
            (Self::One, Event::Begin) => Self::Duplicate(2),
            (Self::Finished, Event::Begin) => Self::Duplicate(1),
            (Self::Duplicate(active), Event::Begin) => Self::Duplicate(active + 1),
            (Self::One | Self::Finished, Event::End) => Self::Finished,
            (Self::Duplicate(active), Event::End) => Self::Duplicate(active.saturating_sub(1)),
        };
    }

    fn finished(self) -> bool {
        matches!(self, Self::Finished | Self::Duplicate(0))
    }
}

pub(crate) struct UnitWriter<'a> {
    recording: &'a Recording,
    unit: &'a str,
}

impl Drop for UnitWriter<'_> {
    fn drop(&mut self) {
        if let Some(unit) = self.recording.lock().units.get_mut(self.unit) {
            unit.writers.advance(Event::End);
        }
    }
}

impl Recording {
    /// A recording that checks once whether the pinned tracer is installed.
    pub fn new() -> Self {
        Self::probed(tracer_supported())
    }

    /// Observe the native verdict. Leave the launch alone if closing it would remove a descriptor
    /// that the plain checker could have inherited.
    pub fn shadow() -> Self {
        Self {
            preserve_inheritance: true,
            ..Self::new()
        }
    }

    /// Observe a native check with a retention allowance sized to its workload and grant.
    pub fn shadow_with_budget(file_count: usize, memory_bytes: u64) -> Self {
        Self {
            preserve_inheritance: true,
            ..Self::with_workload(tracer_supported(), file_count, memory_bytes)
        }
    }

    pub(super) fn preserve_inheritance(&self) -> bool {
        self.preserve_inheritance
    }

    /// A recording for the given answer of the tracer check. Without the tracer, each unit runs
    /// as it would unrecorded and its record says why it was not recorded.
    pub fn probed(supported: io::Result<bool>) -> Self {
        Self::with_retention(supported, Retention::default())
    }

    fn with_workload(supported: io::Result<bool>, file_count: usize, memory_bytes: u64) -> Self {
        Self::with_retention(supported, Retention::for_workload(file_count, memory_bytes))
    }

    fn with_retention(supported: io::Result<bool>, retention: Retention) -> Self {
        let unavailable = match supported {
            Ok(true) => None,
            Ok(false) => Some(format!("{TRACER} is missing or is not strace 7.0")),
            Err(why) => Some(format!("the check for {TRACER} failed: {why}")),
        };
        Self {
            unavailable,
            preserve_inheritance: false,
            state: Mutex::new(State {
                retention,
                ..State::default()
            }),
        }
    }

    /// Why no child can be recorded, or `None` when the tracer is there.
    pub fn unavailable(&self) -> Option<&str> {
        self.unavailable.as_deref()
    }

    /// The finished record of `unit`, taken out of the recording. `None` when a job still
    /// uses the name or no child ran.
    pub fn take(&self, unit: &str) -> Option<UnitRecord> {
        let gathered = {
            let mut state = self.lock();
            if !state.units.get(unit)?.writers.finished() {
                return None;
            }
            let gathered = state.units.remove(unit)?;
            state
                .retention
                .release(gathered.probe.bytes() + gathered.check.bytes());
            gathered
        };
        if gathered.probe.cost.children == 0 && gathered.check.cost.children == 0 {
            return None;
        }
        Some(UnitRecord {
            probe: gathered.probe.record(),
            version: gathered.version,
            check: gathered.check.record(),
        })
    }

    /// Registers a job before it starts any child and keeps its record private while it runs.
    pub(crate) fn begin<'a>(&'a self, unit: &'a str) -> UnitWriter<'a> {
        let mut state = self.lock();
        let State { units, retention } = &mut *state;
        match units.entry(unit.to_owned()) {
            Entry::Vacant(entry) => {
                entry.insert(Gathered::default());
            }
            Entry::Occupied(mut entry) => entry.get_mut().duplicate(retention),
        }
        UnitWriter {
            recording: self,
            unit,
        }
    }

    /// Keeps the parsed version the probe of `unit` printed.
    pub(crate) fn version(&self, unit: &str, text: &str) {
        if let Some(gathered) = self.lock().units.get_mut(unit)
            && matches!(gathered.writers, Writers::One)
        {
            gathered.version = Some(text.to_owned());
        }
    }

    pub(super) fn add(&self, target: Target<'_>, child: Child, cost: Cost) {
        let started = Instant::now();
        let mut state = self.lock();
        let State { units, retention } = &mut *state;
        let Some(gathered) = units.get_mut(target.unit) else {
            return;
        };
        if gathered.writers.finished() {
            return;
        }
        let part = match target.role {
            Role::Probe => &mut gathered.probe,
            Role::Check => &mut gathered.check,
        };
        if matches!(gathered.writers, Writers::One) {
            part.observe(child, retention);
        } else {
            drop(child);
        }
        let settle = started.elapsed();
        part.cost.children += cost.children;
        part.cost.elapsed += cost.elapsed + settle;
        part.cost.finish += cost.finish + settle;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for Recording {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
