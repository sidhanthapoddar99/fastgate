//! `fastgate analyze trend <TARGET>`: one target over the days and the versions of fastgate.

use super::super::args::{Asked, filters_but};
use super::super::page::{Column, Page, count};
use super::super::source::{self, Source, Told};
use super::super::summary::what_was_read;
use super::{Unit, WAITS, rule, runs, said};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{Arg, ArgMatches, Command};
use fastgate_analytics::{commands, local_time};
use fastgate_analyze::{Read, Sides, Trend, Turn};

pub(in super::super) const DOC: Doc = Doc {
    path: "analyze trend",
    examples: &[
        Example {
            run: "fastgate analyze trend t",
            does: "The target t over the last 30 days: the middle of its times per day and per version of fastgate, and the days it changed",
        },
        Example {
            run: "fastgate analyze trend t --from export.zip --project shop --since 92d --until 1h --in-worktree main --command run --starter person --fastgate 0.7.0 --top 20",
            does: "The same from another machine's export, for the runs that persons made with 0.7.0 in the folder main, with at most 20 days",
        },
        Example {
            run: "fastgate analyze trend t --all-projects",
            does: "Every project's target t, each on its own",
        },
    ],
    failing: &[Example {
        run: "fastgate analyze trend t --since yesterday",
        does: "Exit 2: yesterday is no time; 24h, a day such as 2026-12-19 or a release such as 0.7.0 is",
    }],
    related: &["analyze", "analyze compare", "times"],
    exit_codes: &[
        (
            0,
            "the runs were read; a target that never ran is not an error",
        ),
        (2, "a wrong filter, or a zip that is no export"),
        (3, "the store could not be read"),
    ],
    schema: Some(include_str!(
        "../../../../../../../schemas/commands/analyze-trend.json"
    )),
    ..Doc::EMPTY
};

pub(in super::super) fn command() -> Command {
    let mut filters = filters_but(&["target", "result", "full", "filtered"]);
    for filter in &mut filters {
        if filter.get_id() == "since" {
            *filter = filter.clone().default_value("30d");
        }
    }
    Command::new("trend")
        .about("Follow one target over time, and find the day it got slower or faster")
        .long_about(format!(
            "Show the middle of one target's times on each day and with each version of fastgate, \
             and the days from which it was clearly another one than before. Only the times count \
             in which it ran whole and green, for each command and project on its own. The time is \
             without what the target waited for others, where the run recorded it. The time, \
             the core time and the threads used each have their own days, because less core time is \
             less work and more threads used is better scheduling. {} Of the days that part the \
             runs so, the one that parts them best is named, and each part is looked at again. It reads the records only and \
             changes nothing.",
            rule()
        ))
        .arg(
            Arg::new("of")
                .value_name("TARGET")
                .required(true)
                .help("The target's name, as `fastgate analyze` lists it"),
        )
        .arg(source::from_arg())
        .args(filters)
}

pub(in super::super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let target = m.get_one::<String>("of").expect("the target is required");
    let source = Source::open(m)?;
    let mut asked = Asked::read(&source, m)?;
    asked.filter.target = Some(target.clone());
    asked.runs.retain(|run| asked.filter.keeps(run));
    let runs: Vec<&commands::Command> = asked.runs.iter().collect();
    let read = Read::of(&runs);
    let days = match read.first_ms.zip(read.last_ms) {
        Some((first, last)) => local_time::days(first, last)?,
        None => Vec::new(),
    };
    let trends = fastgate_analyze::trend(&runs, target, &days);
    Ok(Outcome::new()
        .text(page(&source.told, &asked, &read, &trends))
        .field("source", &source.told)
        .field("period", asked.period)
        .field("filter", &asked.filter)
        .field("read", &read)
        .field("trends", &trends))
}

fn page(told: &Told, asked: &Asked, read: &Read, trends: &[Trend]) -> String {
    let mut page = Page::default();
    what_was_read(&mut page, told, asked, read);
    for trend in trends {
        one(&mut page, trend, asked.top);
    }
    page.line("");
    page.line(match trends.is_empty() {
        true => "The target did not run in them. `fastgate analyze` lists the targets that did, --since reads further back, and --all-projects reads more.".to_owned(),
        false => rule(),
    });
    if !trends.is_empty() {
        page.line(WAITS);
    }
    page.into_text()
}

fn one(page: &mut Page, trend: &Trend, top: usize) {
    let what = &trend.what;
    let left_out = match trend.left_out {
        0 => String::new(),
        more => {
            format!(". {more} more do not count: they ran some of its cases, or were not green")
        }
    };
    page.part(format!(
        "{} in fastgate {} of {}: whole and green {}{left_out}",
        what.target,
        what.command,
        what.project,
        count(trend.runs, "time")
    ));
    let turns = [
        ("time", Unit::Time, &trend.time_turns),
        ("core time", Unit::Time, &trend.core_turns),
        ("threads used", Unit::Threads, &trend.threads_turns),
    ];
    for (name, unit, turns) in turns {
        if turns.is_empty() {
            page.line(format!(
                "  {name:<12}  no day from which it was clearly another one"
            ));
        }
        for turn in turns {
            page.line(format!("  {name:<12}  {}", turned(unit, turn)));
        }
    }
    let unknown = trend.versions.iter().map(|v| v.sides.waited_ms.unknown);
    match unknown.sum::<usize>() {
        0 => {}
        unknown => page.line(format!(
            "  {unknown} of the {} do not say what the target waited for others, so their time may include waiting",
            count(trend.runs, "run")
        )),
    }
    let rows: Vec<_> = (trend.days.iter())
        .map(|day| row(&day.day, day.runs, &day.sides))
        .collect();
    let last = trend.days.len().saturating_sub(top);
    let title = format!(
        "  The last {} of {}",
        trend.days.len() - last,
        count(trend.days.len(), "day")
    );
    page.table(title, &columns("day"), &rows[last..]);
    let rows: Vec<_> = (trend.versions.iter())
        .map(|version| row(&version.fastgate, version.runs, &version.sides))
        .collect();
    page.table("  By version of fastgate", &columns("version"), &rows);
}

/// `from 2026-12-20 on 24% less: 48s after 1m03s before`.
fn turned(unit: Unit, turn: &Turn) -> String {
    let change = &turn.change;
    let version = match turn.versions.is_empty() {
        true => String::new(),
        false => format!(
            ". The first day here of fastgate {}",
            turn.versions.join(", ")
        ),
    };
    let side = |side: &fastgate_analyze::Side| {
        format!(
            "{} ({}, {} runs)",
            unit.middle(side),
            unit.spread(side),
            runs(side)
        )
    };
    format!(
        "from {} on {}: {} before, {} since{version}",
        turn.day,
        said(change.verdict, change.by, change.can_be_waiting),
        side(&change.before),
        side(&change.after)
    )
}

/// The columns of one run of a target, with what each row is of at their left.
pub(in super::super) fn columns(first: &'static str) -> [Column; 9] {
    [
        Column::Words(first),
        Column::Number("runs"),
        Column::Number("time"),
        Column::Number("usual spread"),
        Column::Number("waited"),
        Column::Number("core time"),
        Column::Number("usual spread"),
        Column::Number("threads used"),
        Column::Number("usual spread"),
    ]
}

pub(in super::super) fn row(name: &str, runs: usize, sides: &Sides) -> Vec<String> {
    let time = &sides.time_ms;
    let mut row = vec![
        name.to_owned(),
        runs.to_string(),
        Unit::Time.middle(time),
        Unit::Time.spread(time),
        Unit::Time.middle(&sides.waited_ms),
    ];
    let numbers = [
        (Unit::Time, &sides.core_ms),
        (Unit::Threads, &sides.threads_used),
    ];
    for (unit, side) in numbers {
        row.extend([unit.middle(side), unit.spread(side)]);
    }
    row
}
