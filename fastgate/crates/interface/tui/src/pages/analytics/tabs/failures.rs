//! Which causes stopped the runs, and which targets were red and green in the same state.

use super::super::here::Here;
use super::super::say::{self, count, runs, short, time, times};
use super::super::table::Tab;
use crate::fmt;
use crate::pages::lists::facts::Fact;
use crate::pages::lists::{Cell, Head, List, Number, Row};
use crate::theme::Role;
use fastgate_analyze::{BothWays, Failures, Met, Read};

pub(super) const NAMES: [&str; 5] = [
    "Failed",
    "Could not run",
    "Time they took",
    "Causes",
    "Without a cause",
];

pub(in super::super) fn tab(here: &Here<'_>, read: &Read, failures: &Failures) -> Tab {
    let several = read.projects.len() > 1;
    Tab {
        numbers: numbers(read, failures),
        bars: None,
        lists: vec![
            both_ways(here, several, failures),
            causes(here, several, failures),
        ],
        nothing: match failures.failed + failures.not_run {
            0 => "Every one of these runs that ended was green.".into(),
            red => format!("{} did not pass, and none says why.", runs(red)),
        },
    }
}

fn numbers(read: &Read, failures: &Failures) -> Vec<Number> {
    let part = |n: usize| {
        let part = fmt::percent(n as u64, read.runs as u64).unwrap_or_default();
        [format!("{part} of {}", runs(read.runs)), part]
    };
    let some = |n: usize| [runs(n), count(n)];
    let without = failures.without_cause;
    vec![
        Number::new("Failed", &some(failures.failed), &part(failures.failed)),
        Number::new(
            "Could not run",
            &some(failures.not_run),
            &part(failures.not_run),
        ),
        Number::new(
            "Time they took",
            &[short(&failures.time)],
            &[
                "after their wait in line".into(),
                "after the wait".into(),
                "to fail".into(),
            ],
        ),
        Number::new(
            "Causes",
            &[count(failures.causes_in_all)],
            &[
                format!("{} met once", count(failures.met_once)),
                format!("{} once", count(failures.met_once)),
            ],
        ),
        Number::new(
            "Without a cause",
            &some(without),
            &["they kept none".into(), "none kept".into()],
        ),
    ]
}

fn cause(met: &Met) -> String {
    let first = met.cause.iter().find(|line| !line.trim().is_empty());
    first.map_or_else(|| "no words kept".to_owned(), |line| line.trim().to_owned())
}

fn causes(here: &Here<'_>, several: bool, failures: &Failures) -> List {
    let row = |met: &Met| {
        let target = match met.target.is_empty() {
            true => "before any target",
            false => &met.target,
        };
        let mut cells = vec![
            Cell::new(cause(met)),
            Cell::new(target),
            Cell::dim(here.when(met.last.started_ms)),
            Cell::new(count(met.runs)),
            Cell::new(short(&met.time)),
        ];
        if several {
            cells.insert(1, Cell::Project(met.project.clone()));
        }
        let cases = (met.cases > 0).then(|| {
            let first = met.case.clone().unwrap_or_default();
            match met.cases {
                1 => first,
                more => format!("{first} and {} more", count(more - 1)),
            }
        });
        let facts = vec![
            vec![
                Fact::new("Project", here.project(&met.project)),
                Fact::new("Target", target),
            ],
            [
                Some(Fact::new("Runs", count(met.runs))),
                Some(Fact::new("Time", time(&met.time))),
                Fact::maybe("Worktrees", met.worktrees.map(count)),
                Some(Fact::new("First", here.when(met.first.started_ms))),
                Some(Fact::new("Last", here.when(met.last.started_ms))),
                Some(Fact::id("Last run", say::id(&met.last))),
            ]
            .into_iter()
            .flatten()
            .collect(),
            [
                Fact::maybe("Case", cases),
                Fact::maybe("At", met.location.as_ref()),
                Some(Fact::new("Cause", met.cause.join(" "))),
            ]
            .into_iter()
            .flatten()
            .collect(),
        ];
        Row {
            key: format!(
                "cause:{}:{}:{}",
                met.project,
                met.target,
                met.cause.join(" ")
            ),
            cells,
            name: cause(met),
            facts,
            parts: Vec::new(),
            more: here.of_run(&met.last),
            goes: here.run(&met.last),
        }
    };
    let mut columns = vec![
        Head::rest("Cause"),
        Head::words("Target", 16, 1),
        Head::words("Last", 12, 2),
        Head::number("Runs", 6, 1),
        Head::number("Time", 9, 0),
    ];
    if several {
        columns.insert(1, Head::words("Project", 14, 2));
    }
    List {
        title: format!(
            "Causes, {} of {}",
            failures.causes.len(),
            count(failures.causes_in_all)
        ),
        columns,
        rows: failures.causes.iter().map(row).collect(),
    }
}

fn both_ways(here: &Here<'_>, several: bool, failures: &Failures) -> List {
    let row = |of: &BothWays| {
        let mut cells = vec![
            Cell::new(&of.target),
            Cell::dim(&of.kind),
            Cell::new(count(of.red)).colour(Role::Bad),
            Cell::new(count(of.green)).colour(Role::Ok),
            Cell::dim(here.when(of.last.started_ms)),
            Cell::new(short(&of.time)),
        ];
        if several {
            cells.insert(1, Cell::Project(of.project.clone()));
        }
        let case = of.case.as_ref().map(|case| match of.cases {
            1 => format!("{case}, red in {}", runs(of.case_runs)),
            more => format!(
                "{case}, red in {}, and {} more",
                runs(of.case_runs),
                count(more - 1)
            ),
        });
        let facts = vec![
            vec![
                Fact::new("Project", here.project(&of.project)),
                Fact::new("Kind", &of.kind),
            ],
            vec![
                Fact::new("States", count(of.states)),
                Fact::new("Red", times(of.red)).colour(Role::Bad),
                Fact::new("Green", times(of.green)).colour(Role::Ok),
                Fact::new("Red time", time(&of.time)),
            ],
            Fact::maybe("Case", case).into_iter().collect(),
            vec![
                Fact::new("Last red", here.when(of.last.started_ms)),
                Fact::id("Last run", say::id(&of.last)),
            ],
        ];
        Row {
            key: format!("both:{}:{}:{}", of.project, of.kind, of.target),
            cells,
            name: of.target.clone(),
            facts,
            parts: Vec::new(),
            more: here.of_run(&of.last),
            goes: here.run(&of.last),
        }
    };
    let mut columns = vec![
        Head::rest("Target"),
        Head::words("Kind", 9, 3),
        Head::number("Red", 6, 0),
        Head::number("Green", 6, 0),
        Head::words("Last red", 12, 2),
        Head::number("Red time", 9, 1),
    ];
    if several {
        columns.insert(1, Head::words("Project", 14, 2));
    }
    List {
        title: format!(
            "Red and green in the same state, {} of {}",
            failures.both_ways.len(),
            count(failures.both_ways_in_all)
        ),
        columns,
        rows: failures.both_ways.iter().map(row).collect(),
    }
}
