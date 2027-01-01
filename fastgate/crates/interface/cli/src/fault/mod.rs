//! A fault of fastgate itself that one finished run or gate shows by its own measurements, and the
//! one question to the user about reporting it. A suspicion is no fault: where a number is missing
//! or something else can be the cause, nothing is said. What is said holds kinds and numbers only,
//! because the same words go into a public report: no name of a project, a check, a file or a person.

mod ended;
mod line;
mod once;
mod own_work;
#[cfg(test)]
mod tests;
mod waits;

pub(crate) use line::{for_agent, for_person, for_reader};
pub(crate) use once::{decline, sent};

use crate::frame::events::INTERRUPTED;
use crate::runview::costs::Costs;
use crate::runview::rows;
use fastgate_base::trace::StageSpan;
use fastgate_base::widths::{Saw, Widths};
use fastgate_store::Home;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What can go wrong in fastgate, the gravest first, which is the order in which they are asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// It crashed, or reached a state that its code does not expect.
    InternalError,
    /// Its own memory limit stopped the tests while the computer had room.
    StoppedWithRoom,
    /// It held the run back while nothing else ran.
    WaitsAlone,
    /// Its own work took a large part of the run.
    SlowItself,
}

impl Kind {
    pub(crate) const ALL: [Self; 4] = [
        Self::InternalError,
        Self::StoppedWithRoom,
        Self::WaitsAlone,
        Self::SlowItself,
    ];

    /// The word that `--fault` and `report decline` take.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::InternalError => "internal-error",
            Self::StoppedWithRoom => "stopped-with-room",
            Self::WaitsAlone => "waits-alone",
            Self::SlowItself => "slow-itself",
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

    /// The fault that the kept report of a run or a gate tells.
    pub(crate) fn in_report(report: &Value) -> Option<Self> {
        let told = &report["fault"];
        let text = |key: &str| told[key].as_str().map(str::to_owned);
        Some(Self {
            kind: Kind::of(told["kind"].as_str()?)?,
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
    [waits::alone(of), own_work::slow(of)]
        .into_iter()
        .flatten()
        .collect()
}

/// Whether nothing but the command itself was at work at any look of the queue: no other run held a
/// thread, and programs outside fastgate kept less than a quarter of its `most` threads busy. That
/// leaves enough cores for work that mostly uses one. At least one look must have measured them.
fn beside_nobody(widths: &Widths, most: u32) -> bool {
    let looks = || widths.entries.iter().filter_map(|width| width.queue_saw);
    let quiet = |saw: Saw| {
        let busy = saw.others.map_or(0.0, |others| others.number());
        saw.granted.number() == 0.0 && busy * 4.0 < f64::from(most)
    };
    widths.left_out == 0 && looks().all(quiet) && looks().any(|saw| saw.others.is_some())
}

/// What reads the end of a command.
#[derive(Debug, Clone, Copy)]
pub(crate) struct End {
    /// Its report is kept, so a later command can read it.
    pub kept: bool,
    /// Somebody reads what it prints.
    pub read: bool,
}

/// Puts the gravest fault of a finished run or gate into its report, with the question for the user
/// when it may be asked.
pub(crate) fn add(doc: &mut Value, costs: Option<&Costs>, end: End) {
    if doc["exit_code"] == INTERRUPTED {
        return;
    }
    let found = all(doc, costs);
    if found.is_empty() {
        return;
    }
    let home = once::may_ask().then(|| home(costs)).flatten();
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

/// As [`add`], for what was `found`. Nothing is asked without a `home` to remember it in.
fn place(doc: &mut Value, found: &[Found], home: Option<&Path>, end: End) {
    let Some(first) = found.first() else { return };
    let run = end.kept.then(|| run_id(doc)).flatten();
    let open = found.iter().map(|found| found.kind);
    let open = open.filter(|kind| run.is_some() || kind.stands_alone());
    let asked = home
        .filter(|_| end.read)
        .and_then(|home| once::first_to_ask(home, open, fastgate_base::time::now_ms()));
    let told = found.iter().find(|found| Some(found.kind) == asked);
    let told = told.unwrap_or(first);
    let ask = asked.map(|kind| line::question(kind, &told.title, run.as_deref()));
    doc["fault"] = json!({
        "kind": told.kind.name(), "title": told.title, "happened": told.happened, "ask": ask,
    });
}

/// The shortest word that names the run of `doc` in a command.
fn run_id(doc: &Value) -> Option<String> {
    let id = doc["short_id"].as_str().or_else(|| doc["run_id"].as_str());
    id.map(str::to_owned)
}

/// Takes the question out of a report that is kept, so a later look at the run does not ask again.
pub(crate) fn asked(doc: &mut Value) {
    if doc["fault"].is_object() {
        doc["fault"]["ask"] = Value::Null;
    }
}

/// The errors of a run, or of a gate and its steps.
fn errors(doc: &Value) -> impl Iterator<Item = &Value> {
    let steps = rows(doc, "rungs").flat_map(|rung| rows(&rung["details"], "diagnostics"));
    let all = rows(doc, "diagnostics").chain(steps);
    all.filter(|row| row["severity"] == "error")
}
