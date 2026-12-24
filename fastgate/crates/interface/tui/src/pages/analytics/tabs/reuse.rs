//! How often an earlier pass answered, and why the other targets ran.

use super::super::here::Here;
use super::super::say::{count, runs, share, short, time, times};
use super::super::table::{Bar, Bars, Tab};
use crate::fmt;
use crate::pages::lists::facts::{Fact, Group};
use crate::pages::lists::{Cell, Goes, Head, List, Number, Row};
use crate::theme::Role;
use fastgate_analyze::{Read, Reason, Reuse, ReusedOf, Time, share as part_of};

pub(super) const NAMES: [&str; 5] = [
    "Reused",
    "Time saved",
    "Ran",
    "Time they ran",
    "Their core time",
];

pub(in super::super) fn tab(here: &Here<'_>, read: &Read, reuse: &Reuse) -> Tab {
    let several = read.projects.len() > 1;
    let mut facts = here.read(read);
    facts.push(chosen(reuse));
    let bars = Bars {
        title: "Reused and run".into(),
        rows: bars(here, reuse),
        facts,
    };
    let has_some = reuse.reused + reuse.ran.times > 0;
    Tab {
        numbers: numbers(reuse),
        bars: has_some.then_some(bars),
        lists: vec![reasons(here, reuse), targets(here, several, reuse)],
        nothing: "No test target ran, and no pass answered for one.".into(),
    }
}

fn numbers(reuse: &Reuse) -> Vec<Number> {
    let all = (reuse.reused + reuse.ran.times) as u64;
    let of = |n: usize| {
        let part = fmt::percent(n as u64, all).unwrap_or_default();
        [
            format!("{part} of {}", times(reuse.reused + reuse.ran.times)),
            part,
        ]
    };
    let some = |n: usize| [times(n), count(n)];
    vec![
        Number::new("Reused", &some(reuse.reused), &of(reuse.reused)),
        Number::new(
            "Time saved",
            &[short(&reuse.saved)],
            &["what they took before".into(), "by reuse".into()],
        ),
        Number::new("Ran", &some(reuse.ran.times), &of(reuse.ran.times)),
        Number::new(
            "Time they ran",
            &[short(&reuse.ran.time)],
            &["of every target".into(), "added up".into()],
        ),
        Number::new(
            "Their core time",
            &[short(&reuse.ran.core)],
            &["test targets alone".into(), "of tests".into()],
        ),
    ]
}

/// The time that passes stood in for against the time of what ran.
fn bars(here: &Here<'_>, reuse: &Reuse) -> Vec<Bar> {
    let known = |time: &Time| time.total();
    let whole = known(&reuse.saved)
        .zip(known(&reuse.ran.time))
        .map(|(saved, ran)| saved.saturating_add(ran));
    let bar = |name: &str, n: usize, took: &Time, role| {
        let part = known(took)
            .zip(whole)
            .and_then(|(took, whole)| part_of(took, whole));
        Bar {
            name: name.to_owned(),
            shares: part
                .map(|part| (part, here.cx.theme.style(role)))
                .into_iter()
                .collect(),
            says: vec![times(n), time(took), share(part)],
        }
    };
    vec![
        bar("an earlier pass", reuse.reused, &reuse.saved, Role::Ok),
        bar("ran", reuse.ran.times, &reuse.ran.time, Role::Measure),
    ]
}

/// The runs that chose some of the cases, and the gates that do not say.
fn chosen(reuse: &Reuse) -> Group {
    let chosen = &reuse.chosen;
    let some = chosen.runs > 0;
    [
        some.then(|| Fact::new("Chose cases", runs(chosen.runs))),
        some.then(|| Fact::new("Their time", time(&chosen.time))),
        (chosen.repeated.runs > 0).then(|| {
            let took = time(&chosen.repeated.time);
            Fact::new(
                "Repeated green",
                format!("{}, {took}", runs(chosen.repeated.runs)),
            )
        }),
        (reuse.gates_unstated > 0).then(|| {
            let gates = fmt::count(reuse.gates_unstated as u64, "gate", "gates");
            Fact::new("Not in it", format!("the lint and types of {gates}"))
        }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn why(reason: &Reason) -> String {
    let said = reason.said();
    said.unwrap_or_else(|| "not recorded, as before fastgate 0.7.1".into())
}

fn names(reason: &Reason) -> Option<String> {
    let names = reason.names.iter();
    let names: Vec<String> = names
        .map(|named| format!("{} ({})", named.name, times(named.times)))
        .collect();
    (!names.is_empty()).then(|| names.join(", "))
}

fn ran(reason: &Reason) -> Group {
    vec![
        Fact::new("Ran", times(reason.ran.times)),
        Fact::new("Time", time(&reason.ran.time)),
        Fact::new("Core time", time(&reason.ran.core)),
    ]
}

fn reasons(here: &Here<'_>, reuse: &Reuse) -> List {
    let whole = reuse.ran.time.total();
    let row = |reason: &Reason| {
        let part = reason.ran.time.total().zip(whole);
        let part = part.and_then(|(time, whole)| part_of(time, whole));
        let mut facts = ran(reason);
        facts.push(Fact::new(
            "Share",
            format!("{} of the time they ran", share(part)),
        ));
        Row {
            key: format!(
                "why:{}:{}",
                reason.why.as_deref().unwrap_or_default(),
                reason.changed.join(",")
            ),
            cells: vec![
                Cell::new(why(reason)),
                Cell::new(count(reason.ran.times)),
                Cell::new(short(&reason.ran.core)),
                Cell::new(share(part)),
                Cell::new(short(&reason.ran.time)),
            ],
            name: crate::say::first_up(&why(reason)),
            facts: vec![
                facts,
                Fact::maybe("Named most", names(reason))
                    .into_iter()
                    .collect(),
            ],
            parts: Vec::new(),
            more: here.command(),
            goes: Goes::Nowhere,
        }
    };
    List {
        title: "Why they ran".into(),
        columns: vec![
            Head::rest("Why"),
            Head::number("Times", 6, 1),
            Head::number("Core time", 9, 3),
            Head::number("Share", 6, 2),
            Head::number("Time", 9, 0),
        ],
        rows: reuse.reasons.iter().map(row).collect(),
    }
}

fn targets(here: &Here<'_>, several: bool, reuse: &Reuse) -> List {
    let row = |of: &ReusedOf| {
        let first = of.reasons.first();
        let mut cells = vec![
            Cell::new(&of.target),
            Cell::dim(&of.kind),
            Cell::new(first.map_or_else(String::new, why)),
            Cell::new(count(of.reused)),
            Cell::new(count(of.ran.times)),
            Cell::new(short(&of.ran.time)),
        ];
        if several {
            cells.insert(1, Cell::Project(of.project.clone()));
        }
        let mut facts = vec![
            vec![
                Fact::new("Project", here.project(&of.project)),
                Fact::new("Kind", &of.kind),
            ],
            vec![
                Fact::new("Reused", times(of.reused)),
                Fact::new("Ran", times(of.ran.times)),
                Fact::new("Time", time(&of.ran.time)),
                Fact::new("Core time", time(&of.ran.core)),
            ],
        ];
        facts.extend(of.reasons.iter().map(|reason| {
            let mut group = vec![Fact::new("Why it ran", why(reason))];
            group.extend(ran(reason));
            group.extend(Fact::maybe("Named most", names(reason)));
            group
        }));
        Row {
            key: format!("reused:{}:{}:{}", of.project, of.kind, of.target),
            cells,
            name: of.target.clone(),
            facts,
            parts: Vec::new(),
            more: here.of_target(&of.project, &of.kind, &of.target),
            goes: here.target(&of.project, &of.kind, &of.target),
        }
    };
    let mut columns = vec![
        Head::rest("Target"),
        Head::words("Kind", 9, 4),
        Head::words("Why", 26, 3),
        Head::number("Reused", 6, 1),
        Head::number("Ran", 6, 1),
        Head::number("Time", 9, 0),
    ];
    if several {
        columns.insert(1, Head::words("Project", 14, 2));
    }
    List {
        title: format!(
            "Targets that ran the longest, {} of {}",
            reuse.targets.len(),
            count(reuse.targets_in_all)
        ),
        columns,
        rows: reuse.targets.iter().map(row).collect(),
    }
}
