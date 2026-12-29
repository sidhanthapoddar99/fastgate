//! Where the time of the runs went: the three numbers, the stages, what to change first, and the
//! targets and runs that took the longest.

use super::super::here::{Here, result_cell};
use super::super::say::{self, count, known, runs, share, short, time};
use super::super::table::{Bar, Bars, Tab};
use crate::analysis::Worth;
use crate::fmt;
use crate::pages::improve;
use crate::pages::lists::facts::Fact;
use crate::pages::lists::{Cell, Goes, Head, List, Number, Row};
use crate::theme::{Phase, Role};
use fastgate_analyze::{Cost, OfTarget, Read, RunRow, Stage, Summary, Time};
use fastgate_status::outcome;

pub(super) const NAMES: [&str; 5] = [
    "Command to verdict",
    "Core time",
    "Threads used",
    "Waited in line",
    "Failed",
];

pub(in super::super) fn tab(here: &Here<'_>, read: &Read, summary: &Summary, worth: &Worth) -> Tab {
    let several = read.projects.len() > 1;
    let mut numbers = three_numbers(read, &summary.cost).to_vec();
    numbers.push(waited(&summary.stages));
    numbers.push(failed(read, summary));
    Tab {
        numbers,
        bars: Some(Bars {
            title: "Where the time went".into(),
            rows: summary
                .stages
                .iter()
                .map(|stage| bar(here, stage))
                .collect(),
            facts: here.read(read),
        }),
        lists: vec![
            findings(here, worth),
            targets(here, several, summary),
            longest(here, several, &summary.longest),
        ],
        ..Tab::default()
    }
}

/// How much work there was, how long a person waited for it, and how well it was spread.
pub(in crate::pages) fn three_numbers(read: &Read, cost: &Cost) -> [Number; 3] {
    let known = |sum: &Time, words: [&str; 2]| match sum.unknown() {
        0 => words.map(str::to_owned),
        unknown => [
            format!("{} unknown", say::targets(unknown)),
            format!("{} unknown", fmt::number(unknown)),
        ],
    };
    [
        Number::new(
            "Command to verdict",
            &[short(&cost.wall)],
            &[
                format!("over {}", runs(read.runs)),
                runs(read.runs),
                count(read.runs),
            ],
        ),
        Number::new(
            "Core time",
            &[short(&cost.core)],
            &known(&cost.core, ["the work of all threads", "all threads"]),
        ),
        Number::new(
            "Threads used",
            &[share(cost.utilisation)],
            &["of those granted".into(), "of granted".into()],
        ),
    ]
}

pub(in super::super) fn waited(stages: &[Stage]) -> Number {
    let waited = stages.iter().find(|stage| stage.stage == "waited");
    let (says, part) = waited.map_or_else(
        || (fmt::UNKNOWN.to_owned(), None),
        |stage| (short(&stage.time), stage.share),
    );
    let part = share(part);
    Number::new(
        "Waited in line",
        &[says],
        &[format!("{part} of the time"), part],
    )
}

fn failed(read: &Read, summary: &Summary) -> Number {
    let failed = summary.results.iter().find(|r| r.result == outcome::FAILED);
    let (failed, took) = failed.map_or((0, Time::default()), |r| (r.runs, r.time));
    let took = short(&took);
    let part = fmt::percent(failed as u64, read.runs as u64).unwrap_or_default();
    Number::new(
        "Failed",
        &[runs(failed), count(failed)],
        &[format!("{part}, took {took}"), took],
    )
}

fn bar(here: &Here<'_>, stage: &Stage) -> Bar {
    let phase = Phase::ALL.into_iter().find(|p| p.word() == stage.stage);
    let t = here.cx.theme;
    let style = phase.map_or(t.style(Role::Dim), |phase| t.phase(phase));
    Bar {
        name: phase.map_or("not recorded", Phase::words).to_owned(),
        shares: stage
            .share
            .map(|share| (share, style))
            .into_iter()
            .collect(),
        // The runs that do not say it are a stage of their own.
        says: vec![known(&stage.time), share(stage.share)],
    }
}

fn findings(here: &Here<'_>, worth: &Worth) -> List {
    let keys = improve::keys(worth);
    let rows = worth.first.iter().zip(keys).map(|((finding, next), key)| {
        let took = fmt::took(finding.time_ms);
        Row {
            cells: vec![
                Cell::new(&finding.title),
                Cell::dim(finding.sure.word()),
                Cell::new(&took),
            ],
            name: finding.message.clone(),
            facts: improve::facts(here.cx, finding),
            parts: Vec::new(),
            more: improve::more(here.cx, finding, next),
            // Improve has the findings of the last 7 days here, whatever days this page shows.
            goes: match here.is_here() {
                true => Goes::Finding {
                    project: finding.project.clone(),
                    key: key.clone(),
                },
                false => Goes::Nowhere,
            },
            key,
        }
    });
    let more = match worth.more {
        0 => String::new(),
        more => format!(", and {} more on Improve", count(more)),
    };
    List {
        title: format!("What to change first{more}"),
        columns: vec![
            Head::sentence("Finding"),
            Head::words("Sure", 8, 1),
            Head::number("Time", 9, 0),
        ],
        rows: rows.collect(),
    }
}

fn targets(here: &Here<'_>, several: bool, summary: &Summary) -> List {
    let row = |of: &OfTarget| {
        let kind = of.kind.as_deref().unwrap_or("reused");
        let mut cells = vec![
            Cell::new(&of.target),
            Cell::dim(kind),
            Cell::new(count(of.ran)),
            Cell::new(count(of.reused)),
            Cell::new(count(of.failed)).colour(if of.failed > 0 { Role::Bad } else { Role::Dim }),
            Cell::new(short(&of.core)),
            Cell::new(short(&of.time)),
        ];
        if several {
            cells.insert(1, Cell::Project(of.project.clone()));
        }
        Row {
            key: format!("target:{}:{kind}:{}", of.project, of.target),
            cells,
            name: of.target.clone(),
            facts: target_facts(here, of),
            parts: Vec::new(),
            more: here.of_target(&of.project, kind, &of.target),
            goes: here.target(&of.project, kind, &of.target),
        }
    };
    let mut columns = vec![
        Head::rest("Check"),
        Head::words("Kind", 9, 3),
        Head::number("Ran", 6, 1),
        Head::number("Reused", 6, 2),
        Head::number("Failed", 6, 2),
        Head::number("Core time", 9, 1),
        Head::number("Time", 9, 0),
    ];
    if several {
        columns.insert(1, Head::words("Project", 14, 1));
    }
    List {
        title: format!(
            "Checks that ran the longest, {} of {}",
            summary.targets.len(),
            count(summary.targets_in_all)
        ),
        columns,
        rows: summary.targets.iter().map(row).collect(),
    }
}

fn target_facts(here: &Here<'_>, of: &OfTarget) -> Vec<Vec<Fact>> {
    let whole = &of.whole;
    let one = |name: &str, unit: say::Unit, side| {
        (whole.runs > 0).then(|| Fact::new(name, unit.spread(side)))
    };
    let sides = &whole.sides;
    vec![
        vec![
            Fact::new("Project", here.project(&of.project)),
            Fact::new("Kind", of.kind.as_deref().unwrap_or("only reused")),
        ],
        vec![
            Fact::new("Ran", say::times(of.ran)),
            Fact::new("Reused", say::times(of.reused)),
            Fact::new("Failed", say::times(of.failed)),
        ],
        vec![
            Fact::new("Time", time(&of.time)),
            Fact::new("Waited", time(&of.waited)),
            Fact::new("Built", time(&of.built)),
            Fact::new("Tested", time(&of.tested)),
            Fact::new("Core time", time(&of.core)),
        ],
        [
            Fact::maybe("Written", of.written.mostly().map(fmt::disk)),
            Fact::maybe("Most memory", of.peak_bytes.map(fmt::gib)),
        ]
        .into_iter()
        .flatten()
        .collect(),
        [
            Some(Fact::new("Whole green", runs(whole.runs))),
            one("One such run", say::Unit::Time, &sides.time_ms),
            one("Its core time", say::Unit::Time, &sides.core_ms),
            one("Its threads", say::Unit::Threads, &sides.threads_used),
        ]
        .into_iter()
        .flatten()
        .collect(),
    ]
}

fn longest(here: &Here<'_>, several: bool, longest: &[RunRow]) -> List {
    let row = |run: &RunRow| {
        let waited = run.waited_ms.map_or_else(|| fmt::UNKNOWN.into(), fmt::took);
        let mut cells = vec![
            Cell::new(say::command(run)),
            Cell::dim(here.when(run.started_ms)),
            result_cell(run),
            Cell::new(&waited),
            Cell::new(fmt::took(run.whole_ms)),
        ];
        if several {
            cells.insert(1, Cell::Project(run.project.clone()));
        }
        let facts = vec![
            Fact::new("Took", fmt::took(run.whole_ms)),
            Fact::new("Waited", waited),
        ];
        here.run_row(run, cells, vec![facts])
    };
    let mut columns = vec![
        Head::rest("Command"),
        Head::words("Started", 12, 1),
        Head::words("Result", 9, 2),
        Head::number("Waited", 9, 2),
        Head::number("Took", 9, 0),
    ];
    if several {
        columns.insert(1, Head::words("Project", 14, 1));
    }
    List {
        title: "Runs that took the longest".into(),
        columns,
        rows: longest.iter().map(row).collect(),
    }
}
