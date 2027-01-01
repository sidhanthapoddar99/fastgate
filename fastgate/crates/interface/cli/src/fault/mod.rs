//! A fault of fastgate itself that one finished run or gate shows by its own measurements, and the
//! line that suggests to report it. A suspicion is no fault: where a number is missing or something
//! else can be the cause, nothing is said. What is said holds kinds and numbers only, because the
//! same words go into a public report: no name of a project, a check, a file or a person.

mod ended;
mod few_threads;
mod line;
mod notes;
mod own_work;
mod spans;
#[cfg(test)]
mod tests;
mod updated;
mod waits;

pub(crate) use line::{for_agent, for_person, for_reader};
pub(crate) use notes::{decline, sent, undo};
pub(crate) use updated::slower as slower_with_update;

use crate::frame::events::INTERRUPTED;
use crate::runview::costs::Costs;
use crate::runview::rows;
use fastgate_base::trace::StageSpan;
use fastgate_base::widths::Widths;
use fastgate_store::Home;
use notes::{Note, State};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What can go wrong in fastgate, the gravest first, which is the order in which they are told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// It crashed, or reached a state that its code does not expect.
    InternalError,
    /// Its own memory limit stopped the tests while the computer had room.
    StoppedWithRoom,
    /// It held the run back while nothing else ran.
    WaitsAlone,
    /// It kept a run on few threads that had tests for more, on a computer that had room for them.
    FewThreads,
    /// Its own work took a large part of the run.
    SlowItself,
    /// The same tests take much longer with it than with the version before.
    SlowerWithUpdate,
}

impl Kind {
    pub(crate) const ALL: [Self; 6] = [
        Self::InternalError,
        Self::StoppedWithRoom,
        Self::WaitsAlone,
        Self::FewThreads,
        Self::SlowItself,
        Self::SlowerWithUpdate,
    ];

    /// The word that `--fault` and `report decline` take.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::InternalError => "internal-error",
            Self::StoppedWithRoom => "stopped-with-room",
            Self::WaitsAlone => "waits-alone",
            Self::FewThreads => "few-threads",
            Self::SlowItself => "slow-itself",
            Self::SlowerWithUpdate => "slower-with-update",
        }
    }

    pub(crate) fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Whether a report about it is worth something without the run's own numbers.
    fn stands_alone(self) -> bool {
        self == Self::InternalError
    }
}

/// One fault, in the words that its report takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) kind: Kind,
    /// One line, the title of the issue.
    pub(crate) title: String,
    pub(crate) happened: String,
}

impl Found {
    /// A bug of a command that kept no report, so nobody knows which one.
    pub(crate) fn of_no_report() -> Self {
        ended::bug_of_no_report()
    }

    /// The fault of this `kind` that the kept report of a run or a gate tells.
    pub(crate) fn in_report(report: &Value, kind: Kind) -> Option<Self> {
        let first = &report["fault"];
        let mut all = std::iter::once(first).chain(rows(first, "others"));
        let told = all.find(|told| told["kind"] == kind.name())?;
        let text = |key: &str| told[key].as_str().map(str::to_owned);
        Some(Self {
            kind,
            title: text("title")?,
            happened: text("happened")?,
        })
    }
}

/// What a command measured of itself by the time its costs are known.
pub(crate) struct Measured<'a> {
    /// `run` or `gate`.
    pub command: &'a str,
    /// The queue's looks while it waited, by ticket.
    pub waits: &'a Value,
    pub widths: Option<&'a Widths>,
    /// The most threads it could ever get.
    pub most_threads: Option<u32>,
    /// Its stages with the time that its own clock starts at on theirs. `None` when some are missing.
    pub stages: Option<(&'a [StageSpan], f64)>,
    pub whole: Duration,
}

/// The faults that the times of a command show.
pub(crate) fn measured(of: &Measured<'_>) -> Vec<Found> {
    [waits::alone(of), few_threads::kept(of), own_work::slow(of)]
        .into_iter()
        .flatten()
        .collect()
}

/// What reads the end of a command.
#[derive(Debug, Clone, Copy)]
pub(crate) struct End {
    /// Its report is kept, so a later command can read it.
    pub kept: bool,
    /// Somebody reads what it prints.
    pub read: bool,
}

/// Puts the faults of a finished run or gate into its report, with what is known of each and the
/// commands for the user's answer, where somebody is to be told.
pub(crate) fn add(doc: &mut Value, costs: Option<&Costs>, end: End) {
    if doc["exit_code"] == INTERRUPTED {
        return;
    }
    let found = all(doc, costs);
    if found.is_empty() {
        return;
    }
    let home = notes::may_tell().then(|| home(costs)).flatten();
    place(doc, &found, home.as_deref(), end);
}

/// The home of a command, or this computer's for one that ended before it knew its own.
fn home(costs: Option<&Costs>) -> Option<PathBuf> {
    match costs {
        Some(costs) => Some(costs.origin.home.root().to_owned()),
        None => {
            let home = Home::existing(&fastgate_store::locate().ok()?).ok()??;
            Some(home.root().to_owned())
        }
    }
}

fn all(doc: &Value, costs: Option<&Costs>) -> Vec<Found> {
    let stopped = || {
        let command = &costs?.command;
        ended::stopped_with_room(doc, &command.command, command.widths.as_ref())
    };
    let of_times = costs.into_iter().flat_map(|costs| costs.faults.clone());
    let first = ended::internal(doc).into_iter().chain(stopped());
    first.chain(of_times).collect()
}

/// A fault, and what is known of its kind where somebody is to be told.
struct Told<'a> {
    found: &'a Found,
    note: Option<Note>,
}

impl Told<'_> {
    fn state(&self) -> Option<State> {
        let note = self.note.as_ref()?;
        Some(note.state(crate::version::shown()))
    }

    fn document(&self, now_ms: u64) -> Value {
        json!({
            "kind": self.found.kind.name(),
            "title": self.found.title,
            "happened": self.found.happened,
            "note": self.note.as_ref().map(|note| line::note(note, crate::version::shown(), now_ms)),
        })
    }
}

/// As [`add`], for what was `found`. Nobody is told without a `home` that notes it.
fn place(doc: &mut Value, found: &[Found], home: Option<&Path>, end: End) {
    if found.is_empty() {
        return;
    }
    let now_ms = fastgate_base::time::now_ms();
    let kinds: Vec<Kind> = found.iter().map(|found| found.kind).collect();
    let home = home.filter(|_| end.read);
    let notes = home.and_then(|home| notes::seen(home, &kinds, now_ms));
    let mut notes = notes.into_iter().flatten();
    let mut told: Vec<Told<'_>> = (found.iter())
        .map(|found| Told {
            found,
            note: notes.next(),
        })
        .collect();
    let run = end.kept.then(|| run_id(doc)).flatten();
    let open = |told: &Told<'_>| {
        let can = run.is_some() || told.found.kind.stands_alone();
        can && told.state() == Some(State::Open)
    };
    let reported = |told: &Told<'_>| told.state() == Some(State::Reported);
    // One that still wants an answer goes before a graver one that has it.
    let named = told.iter().position(open);
    let named = named.or_else(|| told.iter().position(reported));
    let named = told.remove(named.unwrap_or(0));
    let ask = open(&named).then(|| {
        let Found { kind, title, .. } = named.found;
        line::question(*kind, title, run.as_deref())
    });
    let others: Vec<Value> = told.iter().map(|told| told.document(now_ms)).collect();
    let mut fault = named.document(now_ms);
    (fault["ask"], fault["others"]) = (json!(ask), json!(others));
    doc["fault"] = fault;
}

/// The shortest word that names the run of `doc` in a command.
fn run_id(doc: &Value) -> Option<String> {
    let id = doc["short_id"].as_str().or_else(|| doc["run_id"].as_str());
    id.map(str::to_owned)
}

/// Takes what was to be told out of a report that is kept, because it is old by the next look at it.
pub(crate) fn told(doc: &mut Value) {
    if !doc["fault"].is_object() {
        return;
    }
    let fault = &mut doc["fault"];
    (fault["ask"], fault["note"]) = (Value::Null, Value::Null);
    for other in fault["others"].as_array_mut().into_iter().flatten() {
        other["note"] = Value::Null;
    }
}

/// The errors of a run, or of a gate and its steps.
fn errors(doc: &Value) -> impl Iterator<Item = &Value> {
    let steps = rows(doc, "rungs").flat_map(|rung| rows(&rung["details"], "diagnostics"));
    let all = rows(doc, "diagnostics").chain(steps);
    all.filter(|row| row["severity"] == "error")
}
