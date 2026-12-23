//! `fastgate analyze time`: where the time of many runs went, by one thing they have.

use super::args::{Asked, filters};
use super::change::{ONE_RUN, trend};
use super::page::{Column, Page, known, maybe, percent, time, written};
use super::source::{self, Source, Told};
use super::summary::{self, three_numbers, what_was_read};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::builder::PossibleValuesParser;
use clap::parser::ValueSource;
use clap::{Arg, ArgMatches, Command};
use fastgate_analytics::{commands, local_time};
use fastgate_analyze::{By, Clock, Hours, Read, Row, rest};

/// What the rows can be of, as a person types it.
const BY: [(&str, By); 8] = [
    ("project", By::Project),
    ("target", By::Target),
    ("command", By::Command),
    ("worktree", By::Worktree),
    ("starter", By::Starter),
    ("session", By::Session),
    ("day", By::Day),
    ("hour", By::Hour),
];

pub(super) const DOC: Doc = Doc {
    path: "analyze time",
    examples: &[
        Example {
            run: "fastgate analyze time",
            does: "The last 7 days of this project, day by day: how long its runs took, and what of it was waiting, building and testing",
        },
        Example {
            run: "fastgate analyze time --by target --all-projects --since 24h --full --top 20",
            does: "The 20 targets that ran the longest since yesterday in runs that chose no cases: how often each ran, was reused and failed, and what one run of it takes",
        },
        Example {
            run: "fastgate analyze time --by hour --from export.zip --project shop --until 1h --in-worktree main --target t --command run --result failed --starter person --fastgate 0.7.0 --filtered",
            does: "At which hours of the day another machine's failed runs of chosen cases took their time",
        },
    ],
    failing: &[Example {
        run: "fastgate analyze time --by week",
        does: "Exit 2: rows go by project, target, command, worktree, starter, session, day or hour",
    }],
    related: &["analyze", "analyze machine", "analyze reuse", "times"],
    exit_codes: &[
        (0, "the runs were read; none that fits is not an error"),
        (2, "a wrong filter, or a zip that is no export"),
        (3, "the store could not be read"),
    ],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/analyze-time.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    let mut filters = filters();
    for filter in &mut filters {
        if filter.get_id() == "top" {
            *filter = (filter.clone())
                .help("How many rows a list shows at most, of the days the last ones [default: 10, and every day and hour]")
                .hide_default_value(true);
        }
    }
    Command::new("time")
        .about("Show where the time went, by project, target, starter, day or hour")
        .long_about(
            "Split the time of the kept runs into rows by one thing: project, target, command, \
             worktree, starter, one session of an agent, day, or hour of the day. Each row tells \
             how many runs there were and how many failed, their time from command to verdict and \
             what of it was waited, built and tested, the core time, how much of the granted \
             threads was used, and the bytes written. By target the time is the target's own, \
             from its start to its end, and a second table tells what one run of it takes. It \
             reads the records only and changes nothing.",
        )
        .arg(
            Arg::new("by")
                .long("by")
                .value_name("WHAT")
                .value_parser(PossibleValuesParser::new(BY.map(|(name, _)| name)))
                .default_value("day")
                .help("What each row is of"),
        )
        .arg(source::from_arg())
        .args(filters)
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let typed = m.get_one::<String>("by").expect("it has a default");
    let by = BY.iter().find(|(name, _)| name == typed);
    let by = by.expect("clap lets no other word in").1;
    let source = Source::open(m)?;
    let asked = Asked::read(&source, m)?;
    let runs: Vec<&commands::Command> = asked.runs.iter().collect();
    let read = Read::of(&runs);
    let clock = match read.first_ms.zip(read.last_ms) {
        Some((first, last)) => Clock {
            days: local_time::days(first, last)?,
            offsets: local_time::offsets(first, last)?,
        },
        None => Clock::default(),
    };
    let only = asked.filter.target.as_deref();
    let top = match (by, m.value_source("top")) {
        (By::Day | By::Hour, Some(ValueSource::DefaultValue)) => usize::MAX,
        _ => asked.top,
    };
    let hours = fastgate_analyze::hours(&runs, by, &clock, only, top);
    Ok(Outcome::new()
        .text(page(&source.told, &asked, &read, (&hours, typed)))
        .field("source", &source.told)
        .field("period", asked.period)
        .field("filter", &asked.filter)
        .field("read", &read)
        .field("time", &hours))
}

fn page(told: &Told, asked: &Asked, read: &Read, (hours, by): (&Hours, &str)) -> String {
    let mut page = Page::default();
    what_was_read(&mut page, told, asked, read);
    if read.runs == 0 {
        page.line("Nothing to add up. --since reads further back, and --all-projects reads more.");
        return page.into_text();
    }
    page.line("");
    page.line(three_numbers(&hours.cost));
    match hours.by {
        By::Target => of_targets(&mut page, hours, read.projects.len() > 1),
        _ => of_runs(&mut page, hours, by),
    }
    page.line("");
    page.line(
        "`fastgate analyze` tells what is worth doing about it. --json gives every number here.",
    );
    page.into_text()
}

fn of_runs(page: &mut Page, hours: &Hours, by: &str) {
    let listed = hours.rows.len();
    let rows = match (hours.by, listed == hours.in_all) {
        (_, true) => format!("all {listed}"),
        (By::Day, false) => format!("the last {listed} of {}", hours.in_all),
        (_, false) => format!("the {listed} with the most time of {}", hours.in_all),
    };
    let title = format!(
        "Where the time went by {by}, {rows}. It is the time from command to verdict, and runs side by side each count",
    );
    let columns = [
        Column::Words(match hours.by {
            By::Project => "project",
            By::Command => "command",
            By::Worktree => "worktree",
            By::Starter => "started by",
            By::Session => "session",
            By::Hour => "hour",
            By::Day | By::Target => "day",
        }),
        Column::Number("runs"),
        Column::Number("failed"),
        Column::Number("time"),
        Column::Number("share"),
        Column::Number("waited"),
        Column::Number("built"),
        Column::Number("tested"),
        Column::Number("rest"),
        Column::Number("unknown"),
        Column::Number("core time"),
        Column::Number("granted threads used"),
        Column::Number("written"),
    ];
    let rows: Vec<_> = hours.rows.iter().map(|r| row(r, hours.by)).collect();
    page.table(title, &columns, &rows);
    page.line("  rest: getting ready and finishing. unknown: the time of runs that do not say where it went");
}

fn row(row: &Row, by: By) -> Vec<String> {
    let stage = |name: &str| {
        let stage = row.stages.iter().find(|stage| stage.stage == name);
        stage.map_or_else(String::new, |stage| known(&stage.time))
    };
    vec![
        name(row, by),
        row.runs.to_string(),
        row.failed.to_string(),
        time(&row.cost.wall),
        maybe(row.share, percent),
        stage("waited"),
        stage("built"),
        stage("tested"),
        known(&rest(&row.stages)),
        stage("unknown"),
        time(&row.cost.core),
        maybe(row.cost.utilisation, percent),
        written(&row.written),
    ]
}

fn name(row: &Row, by: By) -> String {
    let name = maybe(row.what.name.as_deref(), str::to_owned);
    match (by, &row.what.session) {
        (By::Worktree, _) => end_of(&name),
        // The first characters tell sessions apart, and --json has them whole.
        (_, Some(session)) => format!("{name} {}", session.chars().take(8).collect::<String>()),
        _ => name,
    }
}

/// The longest path beside so many numbers.
const PATH: usize = 40;

/// A long path by its last folders, which tell worktrees apart and which `--in-worktree` takes.
fn end_of(path: &str) -> String {
    let long = path.chars().count().saturating_sub(PATH);
    let Some((from, _)) = path.char_indices().nth(long).filter(|_| long > 0) else {
        return path.to_owned();
    };
    let folder = path[from..].find(['/', '\\']).map_or(from, |at| from + at);
    format!("…{}", &path[folder..])
}

fn of_targets(page: &mut Page, hours: &Hours, several: bool) {
    let (title, mut columns, mut rows) = summary::targets(&hours.targets, hours.in_all, several);
    columns.push(Column::Number("written"));
    for (row, target) in rows.iter_mut().zip(&hours.targets) {
        row.push(written(&target.written));
    }
    page.table(title, &columns, &rows);
    let whole = || hours.targets.iter().filter(|target| target.whole.runs > 0);
    let rows: Vec<_> = whole()
        .map(|target| trend::row(&target.target, target.whole.runs, &target.whole.sides))
        .collect();
    let projects = whole().map(|target| &target.project);
    let columns = trend::columns("target");
    let (columns, rows) = summary::of_project(several, &columns, rows, projects);
    let title = "What one run takes, over the runs of all the target's cases that were green";
    page.table(title, &columns, &rows);
    if !rows.is_empty() {
        page.line(format!("  {ONE_RUN} The time is without what the target waited for others and ran nothing itself, where the run recorded it"));
        page.line("  `fastgate analyze trend <TARGET>` shows one of them over the days");
    }
}
