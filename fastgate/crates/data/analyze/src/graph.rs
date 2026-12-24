//! How often the project's run graph and the passes gave the same answer, what the graph alone would
//! have answered, and every case in which it had a green result for work that then ended red. The
//! passes alone decide, so these numbers say whether the graph may.

use crate::numbers::Time;
use crate::reuse::{Named, Runs, most};
use crate::summary::RunRow;
use fastgate_analytics::commands::{Added, Beside, Command, GraphBeside};
use fastgate_analytics::outcome;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Graph {
    /// The runs that say what the graph would have done.
    pub runs: usize,
    /// Those that do not, though something ran in them or a pass answered.
    pub unstated: usize,
    pub results: Results,
    /// The same for the tests and for each step of a gate by itself.
    pub kinds: Vec<OfKind>,
    pub started: Started,
    /// What the graph alone would have answered and that ran without ending red.
    pub avoided: Runs,
    /// How the work ended that the graph had a green result for.
    pub ended: Vec<Ended>,
    /// Why the two did not say the same or nobody can say, the reason with the most time first.
    pub reasons: Vec<Because>,
    /// How many there are, listed or not.
    pub reasons_in_all: usize,
    /// Every one of the work that ended red though the graph had a green result for it, the newest
    /// first.
    pub red: Vec<RedCase>,
}

/// How the two answers stood to each other. The time of what a pass answered is what it took when it
/// earned that.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Results {
    pub both_reuse: Runs,
    pub both_run: Runs,
    pub only_passes_reuse: Runs,
    pub only_graph_reuses: Runs,
    /// Nobody can say what the graph would have done.
    pub not_compared: Runs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfKind {
    /// `test`, or the gate's step.
    pub kind: String,
    #[serde(flatten)]
    pub results: Results,
}

/// The work that started, and how much of it was compared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Started {
    pub all: Runs,
    pub compared: Runs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ended {
    /// One of the words of [`Beside`].
    pub ended: String,
    #[serde(flatten)]
    pub ran: Runs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Because {
    pub result: String,
    /// `None`: it was not recorded.
    pub why: Option<String>,
    #[serde(flatten)]
    pub ran: Runs,
    /// Whom it was given for the most often, at most three. None where nobody can say what the graph
    /// would have done, because only their number is kept.
    pub names: Vec<Named>,
}

/// Work that the graph had a green result for and that ended red.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RedCase {
    pub run: RunRow,
    pub kind: String,
    pub target: String,
    pub part: Option<String>,
    /// Whether it ended red over the very files that the graph would have called green. Otherwise
    /// nobody can say that the files stood still.
    pub wrong_green: bool,
    /// Whether it ran because no pass stood for it. Otherwise one did, and it ran to check that.
    pub only_graph: bool,
    /// Whether it is a check that found only warnings, which the step lets pass. No pass is kept of
    /// one either, so it counts as red.
    pub only_warnings: bool,
    /// The run whose green it was.
    pub origin: Option<String>,
    /// Its short ID, when it is one of the runs that were read.
    pub origin_short_id: Option<String>,
    /// What the passes saw and the graph did not.
    pub why: Option<String>,
}

const NOTHING_KNOWN: Added = Added {
    known: Duration::ZERO,
    times: 0,
};

/// What `runs`, oldest first, say of the graph, each by what `beside` holds under its ID, with at
/// most `top` reasons.
pub fn graph(runs: &[&Command], beside: &BTreeMap<String, GraphBeside>, top: usize) -> Graph {
    let mut sums = Sums::default();
    let mut red = Vec::new();
    let (mut told, mut unstated) = (0, 0);
    for run in runs.iter().rev() {
        let Some(said) = beside.get(&run.id) else {
            unstated += usize::from(has_worked(run));
            continue;
        };
        told += 1;
        for of in &said.alike {
            let row = Row {
                kind: &of.kind,
                result: &of.result,
                ran: of.ran,
                times: of.times,
                time: of.time,
                core: of.core,
            };
            sums.add(&row);
            if of.result == Beside::NOT_COMPARED {
                sums.because(&row, of.why.as_ref(), None);
            }
        }
        for of in &said.alone {
            let row = Row::alone(of);
            sums.add(&row);
            sums.add_alone(&row, of);
            if of.is_red() {
                red.push(red_case(runs, run, of));
            }
        }
    }
    let reasons_in_all = sums.reasons.len();
    Graph {
        runs: told,
        unstated,
        results: sums.results,
        kinds: (sums.kinds.into_iter())
            .map(|(kind, results)| OfKind { kind, results })
            .collect(),
        started: sums.started,
        avoided: sums.avoided,
        ended: ENDS
            .iter()
            .filter_map(|end| Some((end, sums.ended.get(*end)?)))
            .map(|(end, ran)| Ended {
                ended: (*end).to_owned(),
                ran: *ran,
            })
            .collect(),
        reasons: reasons(sums.reasons, top),
        reasons_in_all,
        red,
    }
}

/// Every way to end, the best one first.
const ENDS: [&str; 5] = [
    Beside::SAME,
    Beside::OTHER_CASES,
    Beside::UNKNOWN,
    Beside::RED,
    Beside::WRONG_GREEN,
];

fn has_worked(run: &Command) -> bool {
    !run.reused.is_empty() || run.targets.iter().any(|target| !target.wall.is_zero())
}

fn red_case(runs: &[&Command], run: &Command, of: &Beside) -> RedCase {
    let origin = |id: &String| runs.iter().find(|run| run.id == *id);
    let is_it = |unit: &&fastgate_analytics::commands::UnitCost| {
        unit.step == of.kind && unit.unit == of.target
    };
    let unit = run.units.iter().find(is_it);
    RedCase {
        run: RunRow::of(run),
        kind: of.kind.clone(),
        target: of.target.clone(),
        part: of.part.clone(),
        wrong_green: of.ended.as_deref() == Some(Beside::WRONG_GREEN),
        only_graph: of.result == Beside::ONLY_GRAPH_REUSES,
        only_warnings: unit.is_some_and(|unit| unit.status == outcome::PASSED),
        origin_short_id: (of.origin.as_ref().and_then(origin)).and_then(|run| run.short_id.clone()),
        origin: of.origin.clone(),
        why: of.why.clone(),
    }
}

/// So many of one result in one run.
struct Row<'a> {
    kind: &'a str,
    result: &'a str,
    ran: bool,
    times: u64,
    time: Added,
    core: Added,
}

impl<'a> Row<'a> {
    fn alone(of: &'a Beside) -> Self {
        let one =
            |time: Option<Duration>| time.map_or(NOTHING_KNOWN, |known| Added { known, times: 1 });
        Self {
            kind: &of.kind,
            result: &of.result,
            ran: of.ran,
            times: 1,
            time: one(of.time),
            core: one(of.core),
        }
    }
}

#[derive(Default)]
struct Sums {
    results: Results,
    kinds: BTreeMap<String, Results>,
    started: Started,
    avoided: Runs,
    ended: BTreeMap<String, Runs>,
    reasons: BTreeMap<(String, Option<String>), Found>,
}

#[derive(Default)]
struct Found {
    ran: Runs,
    names: BTreeMap<String, usize>,
}

impl Sums {
    fn add(&mut self, row: &Row<'_>) {
        self.results.add(row);
        let of_kind = self.kinds.entry(row.kind.to_owned()).or_default();
        of_kind.add(row);
        if row.ran {
            self.started.all.add_row(row);
            if row.result != Beside::NOT_COMPARED {
                self.started.compared.add_row(row);
            }
        }
    }

    fn add_alone(&mut self, row: &Row<'_>, of: &Beside) {
        let only_graph = of.result == Beside::ONLY_GRAPH_REUSES;
        if only_graph || of.result == Beside::ONLY_PASSES_REUSE {
            self.because(row, of.why.as_ref(), Some(&of.target));
        }
        if only_graph && of.ran && !of.is_red() {
            self.avoided.add_row(row);
        }
        if let Some(ended) = &of.ended {
            let ended = self.ended.entry(ended.clone()).or_default();
            ended.add_row(row);
        }
    }

    fn because(&mut self, row: &Row<'_>, why: Option<&String>, name: Option<&String>) {
        let key = (row.result.to_owned(), why.cloned());
        let found = self.reasons.entry(key).or_default();
        found.ran.add_row(row);
        if let Some(name) = name {
            *found.names.entry(name.clone()).or_default() += 1;
        }
    }
}

impl Results {
    /// A word that a newer fastgate wrote and this one does not know is one that nobody can compare.
    fn add(&mut self, row: &Row<'_>) {
        let of = match row.result {
            Beside::BOTH_REUSE => &mut self.both_reuse,
            Beside::BOTH_RUN => &mut self.both_run,
            Beside::ONLY_PASSES_REUSE => &mut self.only_passes_reuse,
            Beside::ONLY_GRAPH_REUSES => &mut self.only_graph_reuses,
            _ => &mut self.not_compared,
        };
        of.add_row(row);
    }
}

impl Runs {
    fn add_row(&mut self, row: &Row<'_>) {
        let add = |sum: &mut Time, part: &Added| {
            sum.add_all(part.known, part.times, row.times.saturating_sub(part.times));
        };
        self.times += usize::try_from(row.times).unwrap_or(usize::MAX);
        add(&mut self.time, &row.time);
        add(&mut self.core, &row.core);
    }
}

fn reasons(found: BTreeMap<(String, Option<String>), Found>, top: usize) -> Vec<Because> {
    let mut reasons: Vec<Because> = (found.into_iter())
        .map(|((result, why), found)| Because {
            result,
            why,
            ran: found.ran,
            names: most(found.names),
        })
        .collect();
    reasons.sort_by_key(|reason| Reverse((reason.ran.time.total(), reason.ran.times)));
    reasons.truncate(top);
    reasons
}
