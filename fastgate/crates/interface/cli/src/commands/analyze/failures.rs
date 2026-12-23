//! `fastgate analyze failures`: what went red, each cause once, and what was red and green in one
//! state.

use super::args::{Asked, filters_but};
use super::page::{Column, Page, count, maybe, moment, time};
use super::source::{self, Source, Told};
use super::summary::{id, of_project, what_was_read};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{ArgMatches, Command};
use fastgate_analytics::commands;
use fastgate_analyze::{BothWays, Failures, Met, Read};

pub(super) const DOC: Doc = Doc {
    path: "analyze failures",
    examples: &[
        Example {
            run: "fastgate analyze failures",
            does: "What went red in this project in the last 7 days: each cause once, with its runs, their time, when it was met first and last, and the targets that were red and green in one state",
        },
        Example {
            run: "fastgate analyze failures --from export.zip --since 92d --until 1h --project shop --in-worktree main --target t --command run --result failed --starter person --fastgate 0.7.0 --full --top 5",
            does: "The same from another machine's export, for one target",
        },
        Example {
            run: "fastgate analyze failures --all-projects --filtered",
            does: "What went red in every project's runs of chosen cases",
        },
    ],
    failing: &[Example {
        run: "fastgate analyze failures --since yesterday",
        does: "Exit 2: yesterday is no time; 24h, a day such as 2026-12-19 or a release such as 0.7.0 is",
    }],
    related: &["analyze", "last", "improve"],
    exit_codes: &[
        (0, "the runs were read, whatever failed in them"),
        (2, "a wrong filter, or a zip that is no export"),
        (3, "the store could not be read"),
    ],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/analyze-failures.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("failures")
        .about("Show what went red: each cause once, and what was red and green in one state")
        .long_about(
            "Show each cause that made a run red once, with how many runs met it, what they took, \
             when it was met first and last and in how many worktrees. Then the targets that were \
             red and green for the same command in the same worktree at the same commit, with no \
             newer uncommitted file. The records do not say whether a file was reverted or \
             deleted in between, so that is a hint at an unsteady test and no proof. It reads \
             the records only and changes nothing.",
        )
        .arg(source::from_arg())
        .args(filters_but(&[]))
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let source = Source::open(m)?;
    let asked = Asked::read(&source, m)?;
    let runs: Vec<&commands::Command> = asked.runs.iter().collect();
    let read = Read::of(&runs);
    let failures = fastgate_analyze::failures(&runs, asked.filter.target.as_deref(), asked.top);
    Ok(Outcome::new()
        .text(page(&source.told, &asked, &read, &failures))
        .field("source", &source.told)
        .field("period", asked.period)
        .field("filter", &asked.filter)
        .field("read", &read)
        .field("failures", &failures))
}

fn page(told: &Told, asked: &Asked, read: &Read, failures: &Failures) -> String {
    let mut page = Page::default();
    what_was_read(&mut page, told, asked, read);
    page.line("");
    let red = failures.failed + failures.not_run;
    if red == 0 {
        page.line(
            "No run was red in them. --since reads further back, and --all-projects reads more.",
        );
        return page.into_text();
    }
    page.line(format!(
        "{} failed and {} could not run or be judged, which took {} after their wait in line",
        count(failures.failed, "run"),
        failures.not_run,
        time(&failures.time)
    ));
    if failures.without_cause > 0 {
        page.line(format!(
            "{} of these {red} have no cause on record",
            failures.without_cause
        ));
    }
    let several = read.projects.len() > 1;
    causes(&mut page, failures, several);
    both_ways(&mut page, failures, several);
    page.line("");
    page.line("`fastgate analyze run <ID>` tells the whole cause and how to run it again. --json gives every number here.");
    page.into_text()
}

fn causes(page: &mut Page, failures: &Failures, several: bool) {
    let columns = [
        Column::Words("target"),
        Column::Number("runs"),
        Column::Number("time"),
        Column::Number("cases"),
        Column::Number("worktrees"),
        Column::Words("first"),
        Column::Words("last"),
        Column::Words("last ID"),
        Column::Words("cause"),
    ];
    let row = |met: &Met| {
        let line = met.cause.iter().find(|line| !line.is_empty());
        vec![
            match met.target.as_str() {
                "" => "before any target".to_owned(),
                target => target.to_owned(),
            },
            met.runs.to_string(),
            time(&met.time),
            met.cases.to_string(),
            maybe(met.worktrees, |n| n.to_string()),
            moment(met.first.started_ms),
            moment(met.last.started_ms),
            id(&met.last).to_owned(),
            line.or(met.location.as_ref()).cloned().unwrap_or_default(),
        ]
    };
    let rows: Vec<_> = failures.causes.iter().map(row).collect();
    let projects = failures.causes.iter().map(|met| &met.project);
    let (columns, rows) = of_project(several, &columns, rows, projects);
    let title = format!(
        "The causes that took the most time or that the most runs met, {} of {}. A run with several counts whole for each, so their times add up to more than the runs took",
        failures.causes.len(),
        failures.causes_in_all
    );
    page.table(title, &columns, &rows);
    if failures.met_once > 0 {
        page.line(format!(
            "  {} of the {} were met by one run alone",
            failures.met_once,
            count(failures.causes_in_all, "cause")
        ));
    }
}

fn both_ways(page: &mut Page, failures: &Failures, several: bool) {
    let columns = [
        Column::Words("target"),
        Column::Words("kind"),
        Column::Number("states"),
        Column::Number("red"),
        Column::Number("green"),
        Column::Number("time of the red"),
        Column::Words("last red ID"),
        Column::Number("cases"),
        Column::Words("the case that was red most often"),
    ];
    let row = |both: &BothWays| {
        vec![
            both.target.clone(),
            both.kind.clone(),
            both.states.to_string(),
            both.red.to_string(),
            both.green.to_string(),
            time(&both.time),
            id(&both.last).to_owned(),
            both.cases.to_string(),
            maybe(both.case.as_ref(), |case| {
                format!("{case} ({})", both.case_runs)
            }),
        ]
    };
    let rows: Vec<_> = failures.both_ways.iter().map(row).collect();
    let projects = failures.both_ways.iter().map(|both| &both.project);
    let (columns, rows) = of_project(several, &columns, rows, projects);
    let title = format!(
        "Red and green in one state, {} of {}. The time is the target's own, from its start to its end",
        failures.both_ways.len(),
        failures.both_ways_in_all
    );
    page.table(title, &columns, &rows);
    page.line(match rows.is_empty() {
        true => "",
        false => "  one state: the same command in the same worktree at the same commit, with no newer uncommitted file and no change that a run itself found. The records do not say whether a file was reverted or deleted in between",
    });
    if failures.without_state > 0 {
        page.line(format!(
            "  {} of {} runs with targets do not say in what state they ran, so more targets can have been both",
            failures.without_state, failures.with_targets
        ));
    }
}
