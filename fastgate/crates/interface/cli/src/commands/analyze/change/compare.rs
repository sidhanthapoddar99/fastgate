//! `fastgate analyze compare`: two runs, two periods or two versions of fastgate.

use super::super::args::{filter, filters_but, text, top};
use super::super::named;
use super::super::period::{FORMS, Period};
use super::super::source::{self, Source};
use super::{rule, rule_of_two, table, two};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{Arg, ArgMatches, Command};
use fastgate_analytics::commands::{self, first_of_version};
use fastgate_analyze::{Comparison, Filter, Read};
use fastgate_diag::{Diagnostic, codes::cli::USAGE};
use serde::Serialize;

pub(in super::super) const DOC: Doc = Doc {
    path: "analyze compare",
    examples: &[
        Example {
            run: "fastgate analyze compare",
            does: "This project's last 7 days against the 7 days before them: which targets and commands got faster, by core time and by threads used",
        },
        Example {
            run: "fastgate analyze compare --fastgate 0.6.2 0.7.0 --from export.zip --project shop --target t --command run --filtered",
            does: "Two versions of fastgate over the same target of another machine's export, for the runs that chose the same cases",
        },
        Example {
            run: "fastgate analyze compare --since 3d --until 1h --before 10d --all-projects --in-worktree main --starter codex --full --top 5",
            does: "The whole runs that Codex made in the folder main in the last 3 days, against those of the 10 days before",
        },
    ],
    failing: &[
        Example {
            run: "fastgate analyze compare 4f2a9c01d7be",
            does: "Exit 2: one run has nothing to be held against. Two IDs, or their first 6 characters, show both runs part by part",
        },
        Example {
            run: "fastgate analyze compare --fastgate 0.1.0 0.7.0",
            does: "Exit 2: no kept run was made by fastgate 0.1.0",
        },
    ],
    related: &["analyze", "last", "times"],
    exit_codes: &[
        (0, "the runs were compared, whatever the difference is"),
        (
            2,
            "a wrong filter, an ID that no kept run has, or a zip that is no export",
        ),
        (3, "the store could not be read"),
    ],
    schema: Some(include_str!(
        "../../../../../../../schemas/commands/analyze-compare.json"
    )),
    ..Doc::EMPTY
};

pub(in super::super) fn command() -> Command {
    let value = |name: &'static str, value: &'static str, help: String| {
        Arg::new(name).long(name).value_name(value).help(help)
    };
    let mut filters = filters_but(&["since", "until", "result", "fastgate"]);
    filters.extend([
        value("since", "WHEN", format!("The later runs are those from then on: {FORMS} [default: 7d]")),
        value("until", "WHEN", "The later runs are those before then; a day counts whole [default: now, or the end of an export's last run]".into()),
        value("before", "WHEN", "The earlier runs are those of so long before --since, or those from this day or release to --since [default: as long as the later ones]".into())
            .conflicts_with("fastgate"),
        Arg::new("fastgate")
            .long("fastgate")
            .value_names(["BEFORE", "AFTER"])
            .num_args(2)
            .help("Hold the runs of one version of fastgate against those of another; --since then reads all kept runs by default"),
    ]);
    let ids = Arg::new("ids")
        .value_names(["ID", "ID"])
        .num_args(2)
        .conflicts_with_all(filters.iter().map(|filter| filter.get_id().clone()))
        .help("Hold two runs against each other, the earlier one first: their IDs, or the first 6 characters or more");
    Command::new("compare")
        .about("Say whether something got faster: two periods, two versions or two runs")
        .long_about(format!(
            "Hold runs against earlier ones: two periods, two versions of fastgate, or two runs. \
             Only like is held against like: a green command against one with the same words that \
             ran and reused the same targets, and a target that ran whole and green against \
             itself. What has no partner is counted and named. Three numbers stand apart: the \
             time, without the wait in line and, of a target, without what it waited for others \
             where the run recorded it; the core time, which is how much work there was; and \
             the threads used on average, which is how well that work was spread. The time is the \
             core time divided by the threads used. {} {} It reads the records only and changes \
             nothing.",
            rule(),
            rule_of_two()
        ))
        .arg(ids)
        .arg(source::from_arg())
        .args(filters)
}

pub(in super::super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let source = Source::open(m)?;
    match m.get_many::<String>("ids") {
        Some(ids) => two_runs(&source, &ids.collect::<Vec<_>>()),
        None => many(&source, m),
    }
}

fn two_runs(source: &Source, ids: &[&String]) -> Result<Outcome, Failure> {
    let [before, after] = ids else {
        unreachable!("the parser takes two")
    };
    let (before, after) = (named(source, before)?, named(source, after)?);
    // Runs of two projects are not alike, so nothing of the second one is a measure.
    let history = source.runs(Some(&before.project), (i64::MIN, i64::MAX))?;
    let runs = fastgate_analyze::two_runs(&before, &after, &history);
    Ok(Outcome::new()
        .text(two::text(&source.told, &runs))
        .field("source", &source.told)
        .field("runs", &runs))
}

/// Which runs one side has.
#[derive(Serialize)]
pub(in super::super) struct Told {
    pub(in super::super) period: Period,
    /// `None` when the period alone parts the sides.
    pub(in super::super) fastgate: Option<String>,
    pub(in super::super) read: Read,
}

/// What was asked for one side.
struct Asked {
    period: Period,
    fastgate: Option<String>,
}

impl Asked {
    fn holds(&self, run: &commands::Command) -> bool {
        (self.period.since_ms..self.period.until_ms).contains(&run.started_ms)
            && (self.fastgate.as_ref()).is_none_or(|version| *version == run.fastgate)
    }
}

fn many(source: &Source, m: &ArgMatches) -> Result<Outcome, Failure> {
    let held = held(source, m)?;
    Ok(Outcome::new()
        .text(table::text(&source.told, &held))
        .field("source", &source.told)
        .field("filter", &held.filter)
        .field("before", &held.before)
        .field("after", &held.after)
        .field("comparison", &held.found))
}

/// Runs against earlier ones.
pub(in super::super) struct Held {
    pub(super) filter: Filter,
    pub(super) top: usize,
    pub(in super::super) before: Told,
    pub(in super::super) after: Told,
    pub(in super::super) found: Comparison,
}

pub(in super::super) fn held(source: &Source, m: &ArgMatches) -> Result<Held, Failure> {
    let asked = asked(source, m)?;
    let filter = Filter {
        // Each side has its own.
        fastgate: None,
        ..filter(source, m)?
    };
    let since = asked.iter().map(|side| side.period.since_ms).min();
    let until = asked.iter().map(|side| side.period.until_ms).max();
    let within = (since.unwrap_or(i64::MIN), until.unwrap_or(i64::MAX));
    let mut runs = source.runs(None, within)?;
    runs.retain(|run| filter.keeps(run));
    let sides = asked.each_ref().map(|side| -> Vec<&commands::Command> {
        runs.iter().filter(|run| side.holds(run)).collect()
    });
    let top = top(m);
    let found = fastgate_analyze::compare(&sides[0], &sides[1], filter.target.as_deref(), top);
    let [before, after] = asked.map(|side| (side.period, side.fastgate));
    let told = |(period, fastgate): (Period, Option<String>), runs: &[&commands::Command]| Told {
        period,
        fastgate,
        read: Read::of(runs),
    };
    let (before, after) = (told(before, &sides[0]), told(after, &sides[1]));
    Ok(Held {
        filter,
        top,
        before,
        after,
        found,
    })
}

/// The two sides: two versions, or two periods of which one ends where the other starts.
fn asked(source: &Source, m: &ArgMatches) -> Result<[Asked; 2], Failure> {
    let (since, until) = (text(m, "since"), text(m, "until"));
    let versions = m.get_many::<String>("fastgate");
    let Some(versions) = versions.map(|v| v.map(|v| v.strip_prefix('v').unwrap_or(v))) else {
        let since = since.as_deref().unwrap_or("7d");
        let after = Period::of(source, since, until.as_deref())?;
        let before = after.before(source, text(m, "before").as_deref())?;
        return Ok([before, after].map(|period| Asked {
            period,
            fastgate: None,
        }));
    };
    let versions: Vec<&str> = versions.collect();
    let mut first_ms = i64::MAX;
    for version in &versions {
        let first = source.ask(|reader| first_of_version(reader, version))?;
        first_ms = first_ms.min(first.ok_or_else(|| {
            let why = format!("no kept run was made by fastgate {version}");
            Diagnostic::error(&USAGE, why)
        })?);
    }
    let period = match &since {
        Some(since) => Period::of(source, since, until.as_deref())?,
        None => Period::from(source, first_ms, until.as_deref())?,
    };
    let [before, after] = versions[..] else {
        unreachable!("the parser takes two")
    };
    Ok([before, after].map(|version| Asked {
        period,
        fastgate: Some(version.to_owned()),
    }))
}
