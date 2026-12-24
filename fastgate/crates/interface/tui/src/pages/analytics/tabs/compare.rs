//! Two periods or two versions held against each other: how many targets and commands took clearly
//! less or more, and each of them with its three numbers.

use super::super::here::Here;
use super::super::say::{Unit, count, runs};
use super::super::table::{Bar, Bars, Tab};
use crate::analysis::Side as Of;
use crate::fmt;
use crate::pages::lists::facts::{Fact, Group};
use crate::pages::lists::{Cell, Goes, Head, List, Number, Row};
use crate::theme::Role;
use fastgate_analyze::{
    Change, Comparison, Counts, Group as Runs, Pair, RunKey, Table, TargetKey, Verdict,
};

pub(super) const NAMES: [&str; 5] = ["Before", "After", "Time", "Core time", "Threads used"];

pub(in super::super) fn tab(
    here: &Here<'_>,
    (before, after): (&Of, &Of),
    found: &Comparison,
) -> Tab {
    if before.read.runs == 0 || after.read.runs == 0 {
        let (empty, _) = match before.read.runs {
            0 => ("before", before),
            _ => ("after", after),
        };
        return Tab {
            numbers: numbers(before, after, found),
            nothing: format!(
                "The side {empty} has no runs, so there is nothing to compare. More days, another \
                 project or two versions may have some."
            ),
            ..Tab::default()
        };
    }
    let several = before.read.projects.len().max(after.read.projects.len()) > 1;
    let mut facts = vec![side(here, "Before", before), side(here, "After", after)];
    facts.push(left_out(&found.targets));
    Tab {
        numbers: numbers(before, after, found),
        bars: Some(Bars {
            title: "What got clearly faster or slower".into(),
            rows: bars(here, found),
            facts,
        }),
        lists: vec![
            list("Targets", &found.targets, several, |pair| {
                target(here, several, pair)
            }),
            list("Commands", &found.commands, several, |pair| {
                command(here, several, pair)
            }),
        ],
        nothing: "No target and no command ran green on both sides, so there is nothing to hold \
                  against each other."
            .into(),
    }
}

fn numbers(before: &Of, after: &Of, found: &Comparison) -> Vec<Number> {
    let side = |name, of: &Of| {
        let of_version = |version: &String| format!("of fastgate {version}");
        let under = of.fastgate.as_ref().map_or_else(String::new, of_version);
        let short = of.fastgate.clone().unwrap_or_default();
        Number::new(
            name,
            &[runs(of.read.runs), count(of.read.runs)],
            &[under, short],
        )
    };
    let verdict = |name, counts: &Counts| {
        let says = format!("{} less, {} more", counts.less, counts.more);
        let of = found.targets.pairs_in_all;
        let under = [
            format!("of {} targets", count(of)),
            format!("of {}", count(of)),
        ];
        Number::new(
            name,
            &[says, format!("{}▼ {}▲", counts.less, counts.more)],
            &under,
        )
    };
    vec![
        side("Before", before),
        side("After", after),
        verdict("Time", &found.targets.time),
        verdict("Core time", &found.targets.core),
        verdict("Threads used", &found.targets.threads_used),
    ]
}

fn side(here: &Here<'_>, name: &str, of: &Of) -> Group {
    let when = |ms: Option<i64>| ms.map(|ms| here.when(ms));
    let known = [
        Some(Fact::new(name, runs(of.read.runs))),
        Fact::maybe("fastgate", of.fastgate.as_ref()),
        Fact::maybe("First run", when(of.read.first_ms)),
        Fact::maybe("Last run", when(of.read.last_ms)),
    ];
    known.into_iter().flatten().collect()
}

/// What was read and is in no pair, by why: how often a target ran before and after.
pub(in super::super) fn left_out<K>(table: &Table<K>) -> Group {
    let sides = [&table.before, &table.after];
    let why = [
        ("Not green", sides.map(|taken| taken.not_green)),
        ("Some cases", sides.map(|taken| taken.narrowed)),
        ("No command", sides.map(|taken| taken.unknown_words)),
        ("No partner", sides.map(|taken| taken.alone)),
    ];
    let of = |(name, [before, after]): (&str, [usize; 2])| {
        let says = || format!("left out: {} before, {} after", count(before), count(after));
        (before + after > 0).then(|| Fact::new(name, says()))
    };
    why.into_iter().filter_map(of).collect()
}

/// How many took clearly less and clearly more of each number. Less time and less work are good,
/// and more threads used are.
fn bars(here: &Here<'_>, found: &Comparison) -> Vec<Bar> {
    let of = [
        (
            "Targets",
            found.targets.pairs_in_all,
            [
                &found.targets.time,
                &found.targets.core,
                &found.targets.threads_used,
            ],
        ),
        (
            "Commands",
            found.commands.pairs_in_all,
            [
                &found.commands.time,
                &found.commands.core,
                &found.commands.threads_used,
            ],
        ),
    ];
    let names = ["time", "core time", "threads used"];
    let rows = of.into_iter().filter(|(_, all, _)| *all > 0);
    rows.flat_map(|(what, all, counts)| {
        names.into_iter().zip(counts).map(move |(name, counts)| {
            let good = if name == "threads used" {
                Role::Warn
            } else {
                Role::Ok
            };
            let bad = if name == "threads used" {
                Role::Ok
            } else {
                Role::Bad
            };
            let part = |n: usize| n as f64 / all as f64;
            let t = here.cx.theme;
            Bar {
                name: format!("{what}, {name}"),
                shares: vec![
                    (part(counts.less), t.style(good)),
                    (part(counts.more), t.style(bad)),
                ],
                says: vec![
                    format!("{} less", count(counts.less)),
                    format!("{} more", count(counts.more)),
                    format!(
                        "{} not clear",
                        count(counts.no_clear_difference + counts.too_few_runs)
                    ),
                ],
            }
        })
    })
    .collect()
}

fn list<K>(what: &str, table: &Table<K>, several: bool, row: impl Fn(&Pair<K>) -> Row) -> List {
    let mut columns = vec![
        Head::rest(match what {
            "Targets" => "Target",
            _ => "Command",
        }),
        Head::number("Runs", 9, 3),
        Head::number("Before", 9, 1),
        Head::number("After", 9, 1),
        Head::words("Time", 22, 0),
        Head::words("Core time", 22, 2),
        Head::words("Threads used", 22, 4),
    ];
    if several {
        columns.insert(1, Head::words("Project", 14, 1));
    }
    List {
        title: format!(
            "{what} on both sides, {} of {}",
            table.pairs.len(),
            count(table.pairs_in_all)
        ),
        columns,
        rows: table.pairs.iter().map(row).collect(),
    }
}

/// Which way is good.
#[derive(Clone, Copy)]
enum Good {
    Less,
    More,
}

fn role(change: &Change, good: Good) -> Role {
    match (change.verdict, good) {
        (Verdict::Less, Good::Less) | (Verdict::More, Good::More) => Role::Ok,
        (Verdict::More, Good::Less) => Role::Bad,
        (Verdict::Less, Good::More) => Role::Warn,
        _ => Role::Dim,
    }
}

fn cells<K>(pair: &Pair<K>, name: String, project: Option<&String>) -> Vec<Cell> {
    let changes = &pair.changes;
    let said = |change: &Change, good| Cell::new(change.said()).colour(role(change, good));
    let mut cells = vec![
        Cell::new(name),
        Cell::dim(format!(
            "{}, {}",
            count(pair.before.runs),
            count(pair.after.runs)
        )),
        Cell::new(Unit::Time.middle(&changes.time_ms.before)),
        Cell::new(Unit::Time.middle(&changes.time_ms.after)),
        said(&changes.time_ms, Good::Less),
        said(&changes.core_ms, Good::Less),
        said(&changes.threads_used, Good::More),
    ];
    if let Some(project) = project {
        cells.insert(1, Cell::Project(project.clone()));
    }
    cells
}

fn facts<K>(pair: &Pair<K>, first: Group) -> Vec<Group> {
    let number = |name: &str, unit: Unit, change: &Change, good| {
        vec![
            Fact::new(name, change.said()).colour(role(change, good)),
            Fact::new("Before", unit.spread(&change.before)),
            Fact::new("After", unit.spread(&change.after)),
        ]
    };
    let side = |of: &Runs| {
        let cases = of.cases.map_or_else(
            || "cases not known".to_owned(),
            |cases| fmt::count(cases, "case", "cases"),
        );
        format!("{}, {cases}", runs(of.runs))
    };
    let changes = &pair.changes;
    vec![
        first,
        vec![
            Fact::new("Before", side(&pair.before)),
            Fact::new("After", side(&pair.after)),
        ],
        number("Time", Unit::Time, &changes.time_ms, Good::Less),
        number("Core time", Unit::Time, &changes.core_ms, Good::Less),
        number(
            "Threads used",
            Unit::Threads,
            &changes.threads_used,
            Good::More,
        ),
    ]
}

fn target(here: &Here<'_>, several: bool, pair: &Pair<TargetKey>) -> Row {
    let key = &pair.what;
    let first = vec![
        Fact::new("Project", here.project(&key.project)),
        Fact::new("Kind", &key.kind),
        Fact::new("Ran in", format!("fastgate {}", key.command)),
    ];
    Row {
        key: format!(
            "pair:{}:{}:{}:{}",
            key.project, key.command, key.kind, key.target
        ),
        cells: cells(pair, key.target.clone(), several.then_some(&key.project)),
        name: key.target.clone(),
        facts: facts(pair, first),
        more: here.of_target(&key.project, &key.kind, &key.target),
        goes: here.target(&key.project, &key.kind, &key.target),
    }
}

fn command(here: &Here<'_>, several: bool, pair: &Pair<RunKey>) -> Row {
    let key = &pair.what;
    let words = std::iter::once(&key.command).chain(&key.args);
    let words = words.map(String::as_str).collect::<Vec<_>>().join(" ");
    let names = |names: &[String]| match names.is_empty() {
        true => "nothing".to_owned(),
        false => names.join(", "),
    };
    let first = vec![
        Fact::new("Project", here.project(&key.project)),
        Fact::new("Ran", names(&key.ran)),
        Fact::new("Reused", names(&key.reused)),
    ];
    Row {
        key: format!(
            "command:{}:{words}:{}:{}",
            key.project,
            key.ran.join(","),
            key.reused.join(",")
        ),
        cells: cells(pair, words.clone(), several.then_some(&key.project)),
        name: words,
        facts: facts(pair, first),
        more: here.command(),
        goes: Goes::Nowhere,
    }
}
