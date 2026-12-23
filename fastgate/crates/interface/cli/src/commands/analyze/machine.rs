//! `fastgate analyze machine`: whether the machine held the runs back.

use super::args::{Asked, filters_but};
use super::change::{ONE_RUN, Unit};
use super::page::{Column, Page, known, maybe, moment, percent, time};
use super::source::{self, Source, Told};
use super::summary::{command as typed, id, of_project, three_numbers, waited_for, what_was_read};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{ArgMatches, Command};
use fastgate_analytics::commands;
use fastgate_analyze::{AtOnce, Beside, FEW, MANY, Machine, Memory, MemoryOf, Read, Waited};
use fastgate_base::format::duration;

pub(super) const DOC: Doc = Doc {
    path: "analyze machine",
    examples: &[
        Example {
            run: "fastgate analyze machine --all-projects",
            does: "The last 7 days of this machine: what the runs waited for in line, how many were at work at once, and how much of their memory their targets held",
        },
        Example {
            run: "fastgate analyze machine --from export.zip --since 92d --until 1h --project shop --in-worktree main --target t --command run --result passed --starter person --fastgate 0.7.0 --full --top 5",
            does: "The same from another machine's export, for the green whole runs of one target",
        },
        Example {
            run: "fastgate analyze machine --since 24h --filtered",
            does: "What this project's runs of chosen cases waited for since yesterday",
        },
    ],
    failing: &[Example {
        run: "fastgate analyze machine --since yesterday",
        does: "Exit 2: yesterday is no time; 24h, a day such as 2026-12-19 or a release such as 0.7.0 is",
    }],
    related: &["queue", "status", "analyze time"],
    exit_codes: &[
        (0, "the runs were read; none that fits is not an error"),
        (2, "a wrong filter, or a zip that is no export"),
        (3, "the store could not be read"),
    ],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/analyze-machine.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("machine")
        .about("Show whether the machine held the runs back: waits, runs at once, memory")
        .long_about(
            "Show what the kept runs waited for in line and the longest of these waits, how many \
             of the runs were at work at once and with how many threads, and how much memory \
             they were granted against what their targets held. Only the runs that the filters \
             keep count, so give --all-projects to see the whole machine. `fastgate analyze time \
             --by hour` shows at which hours of the day the runs waited. It reads the records \
             only and changes nothing.",
        )
        .arg(source::from_arg())
        .args(filters_but(&[]))
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let source = Source::open(m)?;
    let asked = Asked::read(&source, m)?;
    let runs: Vec<&commands::Command> = asked.runs.iter().collect();
    let read = Read::of(&runs);
    let machine = fastgate_analyze::machine(&runs, asked.top);
    Ok(Outcome::new()
        .text(page(&source.told, &asked, &read, &machine))
        .field("source", &source.told)
        .field("period", asked.period)
        .field("filter", &asked.filter)
        .field("read", &read)
        .field("machine", &machine))
}

fn page(told: &Told, asked: &Asked, read: &Read, machine: &Machine) -> String {
    let mut page = Page::default();
    what_was_read(&mut page, told, asked, read);
    if read.runs == 0 {
        page.line("Nothing to add up. --since reads further back, and --all-projects reads more.");
        return page.into_text();
    }
    let several = read.projects.len() > 1;
    page.line("");
    page.line(three_numbers(&machine.cost));
    if let Some(waited) = machine.stages.iter().find(|stage| stage.stage == "waited") {
        page.line(format!(
            "waited in line {}, {} of the time from command to verdict",
            known(&waited.time),
            maybe(waited.share, percent)
        ));
    }
    waits(&mut page, machine);
    longest(&mut page, &machine.longest, several);
    beside(&mut page, &machine.beside);
    memory(&mut page, &machine.memory, several);
    page.line("");
    page.line("Only the runs that the filters keep are in it. --json gives every number here.");
    page.into_text()
}

fn waits(page: &mut Page, machine: &Machine) {
    let columns = [
        Column::Words("waited"),
        Column::Number("runs"),
        Column::Number("time"),
        Column::Number("one run"),
        Column::Number("usual spread"),
        Column::Number("longest"),
    ];
    let row = |wait: &fastgate_analyze::Wait| {
        vec![
            waited_for(wait.kind.as_deref()),
            wait.runs.to_string(),
            time(&wait.time),
            Unit::Time.middle(&wait.each_ms),
            Unit::Time.spread(&wait.each_ms),
            duration(wait.longest_ms),
        ]
    };
    let rows: Vec<_> = machine.waits.iter().map(row).collect();
    let title = "What the runs waited for in line. The time is that of all of them together";
    page.table(title, &columns, &rows);
    if !rows.is_empty() {
        page.line(format!("  one run: {}", lower(ONE_RUN)));
    }
}

/// The sentence as it goes on after a colon.
fn lower(sentence: &str) -> String {
    let mut letters = sentence.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(letters).collect()
    })
}

fn longest(page: &mut Page, longest: &[Waited], several: bool) {
    let columns = [
        Column::Words("ID"),
        Column::Words("started"),
        Column::Number("waited"),
        Column::Number("then took"),
        Column::Words("why"),
        Column::Words("command"),
    ];
    let row = |waited: &Waited| {
        let run = &waited.run;
        let took = (run.waited_ms).map(|ms| run.whole_ms.saturating_sub(ms));
        let said = (waited.reason.clone()).unwrap_or_else(|| waited_for(waited.kind.as_deref()));
        vec![
            id(run).to_owned(),
            moment(run.started_ms),
            maybe(run.waited_ms, duration),
            maybe(took, duration),
            said,
            typed(run),
        ]
    };
    let rows: Vec<_> = longest.iter().map(row).collect();
    let projects = longest.iter().map(|waited| &waited.run.project);
    let (columns, rows) = of_project(several, &columns, rows, projects);
    page.table("The runs that waited the longest", &columns, &rows);
}

fn beside(page: &mut Page, beside: &Beside) {
    let columns = [
        Column::Words("at once"),
        Column::Number("time"),
        Column::Number("share"),
        Column::Number("threads granted"),
    ];
    let row = |at_once: &AtOnce| {
        vec![
            match at_once.runs {
                0 => "none".to_owned(),
                MANY => format!("{MANY} or more"),
                runs => runs.to_string(),
            },
            duration(at_once.ms),
            maybe(at_once.share, percent),
            match at_once.runs {
                0 => String::new(),
                _ => maybe(at_once.threads, |threads| Unit::Threads.say(threads)),
            },
        ]
    };
    let rows: Vec<_> = beside.at_once.iter().map(row).collect();
    let title = "How many of the runs were at work at once. The time is that of the clock, from the first target that started to the last one that ended";
    page.table(title, &columns, &rows);
    if !rows.is_empty() {
        page.line("  a run is at work from the start of its first target to the end of its last one. threads granted: together, on average");
    }
    lacking(
        page,
        (beside.unknown, beside.runs),
        "when their targets ran, or how many threads they had",
    );
}

/// `3 of 40 runs with targets do not say …`, when there are such.
fn lacking(page: &mut Page, (unknown, known): (usize, usize), what: &str) {
    if unknown > 0 {
        page.line(format!(
            "  {unknown} of {} runs with targets do not say {what}, and are not in it",
            unknown + known
        ));
    }
}

/// So many names of targets are listed.
const NAMES: usize = 3;

fn names(targets: &[String]) -> String {
    let (listed, more) = targets.split_at(targets.len().min(NAMES));
    let listed = listed.join(", ");
    match more.len() {
        0 => listed,
        more => format!("{listed} and {more} more"),
    }
}

fn memory(page: &mut Page, memory: &Memory, several: bool) {
    let columns = [
        Column::Words("runs of"),
        Column::Number("runs"),
        Column::Number("share"),
        Column::Number("granted"),
        Column::Number("usual spread"),
        Column::Number("held at most"),
        Column::Number("usual spread"),
        Column::Number("of the granted"),
        Column::Number("usual spread"),
    ];
    let row = |of: &MemoryOf| {
        let numbers = [
            (Unit::Bytes, &of.granted_bytes),
            (Unit::Bytes, &of.held_bytes),
            (Unit::Share, &of.held_share),
        ];
        let numbers = numbers.map(|(unit, side)| [unit.middle(side), unit.spread(side)]);
        [
            names(&of.targets),
            of.runs.to_string(),
            maybe(of.share, percent),
        ]
        .into_iter()
        .chain(numbers.into_iter().flatten())
        .collect::<Vec<_>>()
    };
    let rows: Vec<_> = memory.rows.iter().map(row).collect();
    let projects = memory.rows.iter().map(|of| &of.project);
    let (columns, rows) = of_project(several, &columns, rows, projects);
    let title = format!(
        "The memory that one run was granted, and what its targets held of it, {} of {}",
        memory.rows.len(),
        memory.in_all
    );
    page.table(title, &columns, &rows);
    if !rows.is_empty() {
        page.line("  share: of all the memory granted, for as long as the runs had it. held at most: the most of each target, added up over the run's targets");
    }
    lacking(
        page,
        (memory.unknown, memory.runs),
        "how much they were granted or their targets held",
    );
    if let Some(follows) = follows(memory) {
        page.line(format!("  {follows}"));
    }
}

/// What follows for the runs that had the most of the memory, when nine in ten of them held less
/// than half of what they were granted.
fn follows(memory: &Memory) -> Option<String> {
    let first = memory.rows.first().filter(|of| of.runs >= FEW)?;
    let most = first.held_share.high.filter(|high| *high < 0.5)?;
    Some(format!(
        "Nine in ten runs of {} held no more than {} of the memory they were granted, so fastgate could charge such a run less, unless its containers and services need the rest, which no run records",
        names(&first.targets),
        percent(most),
    ))
}
