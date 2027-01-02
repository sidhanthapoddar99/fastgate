//! `fastgate analyze reuse`: what the earlier passes answered, and why the other targets ran.

use super::args::{Asked, filters_but};
use super::many::Many;
use super::page::{Column, Page, count, known, maybe, percent, time};
use super::source::{self, Told};
use super::summary::{of_project, part_of, what_was_read};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{ArgMatches, Command};
use fastgate_analyze::{Chosen, Read, Reason, Reuse, ReusedOf, UnopenedCause, share};
use fastgate_base::format::duration;

pub(super) const DOC: Doc = Doc {
    path: "analyze reuse",
    examples: &[
        Example {
            run: "fastgate analyze reuse",
            does: "The last 7 days of this project: how often an earlier pass answered for a test group or another check, why the others ran and what that took",
        },
        Example {
            run: "fastgate analyze reuse --from export.zip --since 92d --until 1h --project shop --in-worktree main --target t --command run --result passed --starter person --fastgate 0.7.1 --full --top 20",
            does: "The same from another machine's export for the check t: the green full runs that persons made with 0.7.1 in the folder main, with at most 20 rows in a list",
        },
        Example {
            run: "fastgate analyze reuse --all-projects --filtered",
            does: "What the runs that chose some of the cases took in every project, and how much of it repeated a green command",
        },
    ],
    failing: &[Example {
        run: "fastgate analyze reuse --since yesterday",
        does: "Exit 2: yesterday is no time; 24h, a day such as 2026-12-19 or a release such as 0.7.0 is",
    }],
    related: &["analyze", "analyze time", "cache status"],
    exit_codes: &[
        (0, "the runs were read; none that fits is not an error"),
        (2, "a wrong filter, or a zip that is no export"),
        (3, "the store could not be read"),
    ],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/analyze-reuse.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("reuse")
        .about("Show why checks ran though an earlier pass could have answered")
        .long_about(
            "Show how often an earlier pass answered for a test group or for a lint, type or \
             custom check, and why the others ran, with the time and the core time \
             that took. fastgate records the reasons and these checks since 0.7.1. The \
             reason is unknown for older runs, and those that do not name these checks are counted apart. The runs that \
             chose some of the cases stand apart too, because before 0.7.1 no pass answered for \
             them. --target names a test group, and then no other check counts. It reads the \
             records only and changes nothing.",
        )
        .arg(source::from_arg())
        .args(filters_but(&[]))
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let many = read(m)?;
    let text = page(&many.source.told, &many.asked, &many.read, &many.found);
    Ok(many.outcome("reuse", text))
}

pub(super) fn read(m: &ArgMatches) -> Result<Many<Reuse>, Failure> {
    Many::of(m, |runs, asked| {
        fastgate_analyze::reuse(runs, asked.filter.target.as_deref(), asked.top)
    })
}

fn page(told: &Told, asked: &Asked, read: &Read, reuse: &Reuse) -> String {
    let mut page = Page::default();
    what_was_read(&mut page, told, asked, read);
    page.line("");
    if reuse.reused + reuse.ran.times == 0 {
        page.line("No test group ran in them, and no pass answered for one. --since reads further back, and --all-projects reads more.");
        older_runs(&mut page, reuse);
        return page.into_text();
    }
    page.line(format!(
        "An earlier pass answered {} for a test group or another check, which took {} there. {} one ran: {}, core time {}.",
        count(reuse.reused, "time"),
        time(&reuse.saved),
        count(reuse.ran.times, "time"),
        time(&reuse.ran.time),
        time(&reuse.ran.core),
    ));
    older_runs(&mut page, reuse);
    reasons(&mut page, reuse, asked.top);
    unopened_recipes(&mut page, &reuse.unopened_recipes);
    chosen(&mut page, &reuse.chosen);
    targets(&mut page, reuse, read.projects.len() > 1);
    page.line("");
    page.line("A check's time leaves out known waits for others. A run records core time for lint, types and the project's own checks by kind, so each check's share is unknown. Checks of one run work side by side, so their times add up to more than the runs took. `fastgate why <CHECK>` tells what a pass of a check counts.");
    page.into_text()
}

fn older_runs(page: &mut Page, reuse: &Reuse) {
    if reuse.runs_unstated > 0 {
        page.line(format!(
            "{} not say what became of the lint and type checks, as every one of a fastgate before 0.7.1, so those are in no number here.",
            match reuse.runs_unstated {
                1 => "1 run does".to_owned(),
                more => format!("{more} runs do"),
            }
        ));
    }
}

fn reasons(page: &mut Page, reuse: &Reuse, top: usize) {
    let columns = [
        Column::Words("why"),
        Column::Number("times"),
        Column::Number("time"),
        Column::Number("share"),
        Column::Number("core time"),
        Column::Words("names it gave"),
    ];
    let whole = reuse.ran.time.total();
    let part = |reason: &Reason| share(reason.ran.time.total()?, whole?);
    let row = |reason: &Reason| {
        vec![
            why(reason),
            reason.ran.times.to_string(),
            known(&reason.ran.time),
            maybe(part(reason), percent),
            time(&reason.ran.core),
            names(reason),
        ]
    };
    let listed = reuse.reasons.iter().take(top);
    page.table(
        "Why they ran",
        &columns,
        &listed.map(row).collect::<Vec<_>>(),
    );
    match reuse.reasons.len().saturating_sub(top) {
        0 => {}
        more => page.line(format!("  and {}", count(more, "more reason"))),
    }
    if reuse.reasons.iter().any(|reason| reason.why.is_none()) {
        page.line("  unknown: the run kept no reason, as every run of a fastgate before 0.7.1");
    }
}

fn why(reason: &Reason) -> String {
    maybe(reason.said(), |said| said)
}

/// `PATH (3), LANG (1)`.
fn names(reason: &Reason) -> String {
    let names = reason.names.iter();
    let names: Vec<String> = names.map(|n| format!("{} ({})", n.name, n.times)).collect();
    names.join(", ")
}

fn unopened_recipes(page: &mut Page, causes: &[UnopenedCause]) {
    if causes.is_empty() {
        return;
    }
    page.line("");
    page.line("Ran again on unopened recipe files");
    for cause in causes {
        let groups: Vec<&str> = cause.targets.iter().map(|t| t.target.as_str()).collect();
        page.line(format!(
            "  recipe `{}`: {} ({} in {} of {})",
            cause.recipe,
            groups.join(", "),
            duration(cause.wall_ms),
            cause.proven_runs,
            count(cause.total_runs, "run"),
        ));
        if !cause.recommendation.is_empty() {
            page.line(format!("    {}", cause.recommendation));
        }
    }
}

fn chosen(page: &mut Page, chosen: &Chosen) {
    if chosen.runs == 0 {
        return;
    }
    let again = chosen.repeated;
    page.part("The runs that chose some of the cases");
    page.line(format!(
        "  {} took {} after the wait in line. Since fastgate 0.7.1 an earlier pass can answer for such a run, of the whole check or of the same choice",
        count(chosen.runs, "run"),
        time(&chosen.time),
    ));
    let state =
        "came after the same command was green at the same commit, with no newer uncommitted file";
    page.line(match again.runs {
        0 => format!("  none of them {state}"),
        runs => format!("  {runs} of them {state}: {}", time(&again.time)),
    });
    if chosen.unstated > 0 {
        page.line(format!(
            "  {} of them do not say in what state they ran, so whether they repeated a green one is unknown",
            chosen.unstated
        ));
    }
}

fn targets(page: &mut Page, reuse: &Reuse, several: bool) {
    let columns = [
        Column::Words("check"),
        Column::Words("kind"),
        Column::Number("reused"),
        Column::Number("ran"),
        Column::Number("time"),
        Column::Number("core time"),
        Column::Words("mostly because"),
        Column::Number("times"),
    ];
    let row = |of: &ReusedOf| {
        let first = of.reasons.first();
        vec![
            of.target.clone(),
            of.kind.clone(),
            part_of(of.reused, of.reused + of.ran.times),
            of.ran.times.to_string(),
            time(&of.ran.time),
            time(&of.ran.core),
            first.map(why).unwrap_or_default(),
            first.map_or_else(String::new, |r| r.ran.times.to_string()),
        ]
    };
    let rows: Vec<_> = reuse.targets.iter().map(row).collect();
    let projects = reuse.targets.iter().map(|of| &of.project);
    let (columns, rows) = of_project(several, &columns, rows, projects);
    let title = format!(
        "The checks and units that ran the longest, {} of {}, each with the reason that took the most time",
        reuse.targets.len(),
        reuse.targets_in_all
    );
    page.table(title, &columns, &rows);
}
