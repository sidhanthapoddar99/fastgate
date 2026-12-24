//! What the runs waited for, and whether the machine held them back: how many were at work at
//! once, and how much of their memory they held.

use super::super::here::Here;
use super::super::say::{self, Unit, count, runs, share, short, time};
use super::super::table::{Bar, Bars, Tab};
use super::summary::{three_numbers, waited};
use crate::fmt;
use crate::pages::lists::facts::Fact;
use crate::pages::lists::{Cell, Goes, Head, List, Number, Row};
use crate::theme::Role;
use fastgate_analyze::{AtOnce, MANY, Machine, MemoryOf, Read, Wait, Waited};
use fastgate_status::wait::for_what;

pub(super) const NAMES: [&str; 5] = [
    "Waited in line",
    "Runs that waited",
    "Command to verdict",
    "Core time",
    "Threads used",
];

pub(in super::super) fn tab(here: &Here<'_>, read: &Read, machine: &Machine) -> Tab {
    let several = read.projects.len() > 1;
    let mut numbers = vec![waited(&machine.stages), waiting(read, machine)];
    numbers.extend(three_numbers(read, &machine.cost));
    let bars = Bars {
        title: "Runs at work at once".into(),
        rows: machine
            .beside
            .at_once
            .iter()
            .map(|at| bar(here, at))
            .collect(),
        facts: here.read(read),
    };
    Tab {
        numbers,
        bars: Some(bars).filter(|bars| !bars.rows.is_empty()),
        lists: vec![
            waits(here, &machine.waits),
            longest(here, several, &machine.longest),
            memory(here, several, machine),
        ],
        nothing: "No run waited in line, and none says what memory it was granted.".into(),
    }
}

/// How many runs waited, and the longest wait.
fn waiting(read: &Read, machine: &Machine) -> Number {
    let waited: usize = machine.waits.iter().map(|wait| wait.runs).sum();
    let longest = machine.waits.iter().map(|wait| wait.longest_ms).max();
    let longest = longest.map(fmt::took).unwrap_or_default();
    let of = fmt::percent(waited as u64, read.runs as u64).unwrap_or_default();
    Number::new(
        "Runs that waited",
        &[runs(waited), count(waited)],
        &[
            format!("{of}, longest {longest}"),
            format!("{of}, {longest}"),
            of,
        ],
    )
}

/// What a run waited for, in words where the queue's own word has some.
fn waited_for(kind: Option<&str>) -> String {
    let said = kind.map(|kind| for_what(kind).unwrap_or(kind).to_owned());
    said.unwrap_or_else(|| "for something not recorded".into())
}

/// The same with the queue's own word behind it where another wait of `all` reads alike and only
/// the word tells the two apart.
fn told_apart(wait: &Wait, all: &[Wait]) -> String {
    let why = waited_for(wait.kind.as_deref());
    let alike = all.iter().filter(|w| waited_for(w.kind.as_deref()) == why);
    match &wait.kind {
        Some(kind) if alike.count() > 1 && !why.ends_with(kind) => format!("{why} ({kind})"),
        _ => why,
    }
}

fn waits(here: &Here<'_>, waits: &[Wait]) -> List {
    let row = |wait: &Wait| {
        let why = told_apart(wait, waits);
        Row {
            key: format!("wait:{}", wait.kind.as_deref().unwrap_or_default()),
            cells: vec![
                Cell::new(&why),
                Cell::new(count(wait.runs)),
                Cell::new(Unit::Time.middle(&wait.each_ms)),
                Cell::new(fmt::took(wait.longest_ms)),
                Cell::new(short(&wait.time)),
            ],
            name: format!("Waited {why}"),
            facts: vec![
                [
                    Some(Fact::new("Runs", count(wait.runs))),
                    Fact::maybe("Its word", wait.kind.as_ref()),
                ]
                .into_iter()
                .flatten()
                .collect(),
                vec![
                    Fact::new("All together", time(&wait.time)),
                    Fact::new("One run", Unit::Time.spread(&wait.each_ms)),
                    Fact::new("Longest", fmt::took(wait.longest_ms)),
                ],
            ],
            parts: Vec::new(),
            more: here.command(),
            goes: Goes::Nowhere,
        }
    };
    List {
        title: "What the runs waited for".into(),
        columns: vec![
            Head::rest("Waited"),
            Head::number("Runs", 6, 1),
            Head::number("One run", 9, 2),
            Head::number("Longest", 9, 2),
            Head::number("Time", 9, 0),
        ],
        rows: waits.iter().map(row).collect(),
    }
}

fn longest(here: &Here<'_>, several: bool, longest: &[Waited]) -> List {
    let row = |waited: &Waited| {
        let run = &waited.run;
        let why = (waited.reason.clone()).unwrap_or_else(|| waited_for(waited.kind.as_deref()));
        let took = |ms: Option<u64>| ms.map_or_else(|| fmt::UNKNOWN.into(), fmt::took);
        let then = run.waited_ms.map(|ms| run.whole_ms.saturating_sub(ms));
        let mut cells = vec![
            Cell::new(say::command(run)),
            Cell::dim(here.when(run.started_ms)),
            Cell::new(&why),
            Cell::new(took(then)),
            Cell::new(took(run.waited_ms)),
        ];
        if several {
            cells.insert(1, Cell::Project(run.project.clone()));
        }
        let facts = vec![
            Fact::new("Waited", took(run.waited_ms)),
            Fact::new("Why", why),
            Fact::new("Then took", took(then)),
        ];
        here.run_row(run, cells, vec![facts])
    };
    let mut columns = vec![
        Head::rest("Command"),
        Head::words("Started", 12, 2),
        Head::words("Why", 24, 1),
        Head::number("Then took", 9, 3),
        Head::number("Waited", 9, 0),
    ];
    if several {
        columns.insert(1, Head::words("Project", 14, 1));
    }
    List {
        title: "Runs that waited the longest".into(),
        columns,
        rows: longest.iter().map(row).collect(),
    }
}

fn bar(here: &Here<'_>, at_once: &AtOnce) -> Bar {
    let name = match at_once.runs {
        0 => "none".to_owned(),
        1 => "one run".to_owned(),
        MANY => format!("{MANY} runs or more"),
        runs => format!("{runs} runs"),
    };
    let threads = match (at_once.runs, at_once.threads) {
        (0, _) => String::new(),
        (_, Some(threads)) => format!("{} threads granted", fmt::threads(threads)),
        (_, None) => format!("threads {}", fmt::UNKNOWN),
    };
    let style = here.cx.theme.style(Role::Measure);
    Bar {
        name,
        shares: at_once
            .share
            .map(|share| (share, style))
            .into_iter()
            .collect(),
        says: vec![fmt::took(at_once.ms), share(at_once.share), threads],
    }
}

fn memory(here: &Here<'_>, several: bool, machine: &Machine) -> List {
    let memory = &machine.memory;
    let row = |of: &MemoryOf| {
        let names = of.targets.join(", ");
        let mut cells = vec![
            Cell::new(&names),
            Cell::new(count(of.runs)),
            Cell::new(Unit::Memory.middle(&of.granted_bytes)),
            Cell::new(Unit::Memory.middle(&of.held_bytes)),
            Cell::new(Unit::Share.middle(&of.held_share)),
        ];
        if several {
            cells.insert(1, Cell::Project(of.project.clone()));
        }
        Row {
            key: format!("memory:{}:{names}", of.project),
            cells,
            name: names.clone(),
            facts: vec![
                vec![
                    Fact::new("Project", here.project(&of.project)),
                    Fact::new("Runs", count(of.runs)),
                    Fact::new(
                        "Share",
                        format!("{} of all that was granted", share(of.share)),
                    ),
                ],
                vec![
                    Fact::new("Granted", Unit::Memory.spread(&of.granted_bytes)),
                    Fact::new("Held", Unit::Memory.spread(&of.held_bytes)),
                    Fact::new("Held of it", Unit::Share.spread(&of.held_share)),
                ],
            ],
            parts: Vec::new(),
            more: here.command(),
            goes: Goes::Nowhere,
        }
    };
    let mut columns = vec![
        Head::rest("Runs of"),
        Head::number("Runs", 6, 2),
        Head::number("Granted", 9, 1),
        Head::number("Held", 9, 1),
        Head::number("Held of it", 10, 0),
    ];
    if several {
        columns.insert(1, Head::words("Project", 14, 3));
    }
    List {
        title: format!(
            "Memory of one run, {} of {}",
            memory.rows.len(),
            count(memory.in_all)
        ),
        columns,
        rows: memory.rows.iter().map(row).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_analyze::example::Example;

    #[test]
    fn two_waits_that_read_alike_have_the_queue_s_own_word() {
        let made_up = Example::new(1_800_000_000_000, ["shop", "tool", "small"]).machine();
        let of = |kind: Option<&str>| Wait {
            kind: kind.map(str::to_owned),
            ..made_up.waits[0].clone()
        };
        let all = [
            of(Some("threads")),
            of(Some("share-threads")),
            of(Some("floor")),
            of(Some("next")),
            of(None),
        ];
        let said = all.iter().map(|wait| told_apart(wait, &all));
        let want = [
            "for threads",
            "for threads (share-threads)",
            "for memory",
            "next",
            "for something not recorded",
        ];
        assert_eq!(said.collect::<Vec<_>>(), want);
    }
}
