//! `fastgate analyze` as text.

use super::args::Asked;
use super::findings;
use super::many::Many;
use super::page::{
    Column, Page, count, known, maybe, moment, mostly, of_targets, percent, time, time_of_targets,
};
use super::source::{Kind, Told};
use fastgate_analyze::{Cost, Filter, OfTarget, Read, RunRow, Stage, Summary};
use fastgate_base::format::{bytes, duration};
use fastgate_status::wait::for_what;

pub(super) fn text(many: &Many<Summary>, findings: &findings::Told) -> String {
    let (read, summary) = (&many.read, &many.found);
    let mut page = Page::default();
    what_was_read(&mut page, &many.source.told, &many.asked, read);
    if read.runs == 0 {
        page.line("Nothing to add up. --since reads further back, and --all-projects reads more.");
        return page.into_text();
    }
    page.line("");
    three_numbers(&mut page, &summary.cost);
    page.table("Where the time went", &STAGES, &stage_rows(&summary.stages));
    results(&mut page, summary);
    waits(&mut page, summary);
    let several = read.projects.len() > 1;
    let (title, columns, rows) = targets(&summary.targets, summary.targets_in_all, several);
    page.table(title, &columns, &rows);
    longest(&mut page, &summary.longest, several);
    findings.write(&mut page);
    page.line("");
    page.line("`fastgate analyze run <ID>` tells everything about one run. --json gives every number here.");
    page.into_text()
}

/// The first lines of every answer about many runs.
pub(super) fn what_was_read(page: &mut Page, told: &Told, asked: &Asked, read: &Read) {
    let from = place(told);
    page.line(format!(
        "{} from {} to {}, from {from}",
        count(read.runs, "run"),
        moment(asked.period.since_ms),
        moment(asked.period.until_ms),
    ));
    projects_and_gaps(page, told, (&asked.filter, asked.top), read);
}

/// The projects of the runs, and what the runs and the source lack.
pub(super) fn projects_and_gaps(
    page: &mut Page,
    told: &Told,
    (filter, top): (&Filter, usize),
    read: &Read,
) {
    let (listed, more) = read.projects.split_at(read.projects.len().min(top));
    let mut projects: Vec<String> = (listed.iter())
        .map(|p| format!("{} ({})", p.project, p.runs))
        .collect();
    if !more.is_empty() {
        projects.push(format!("{} more", more.len()));
    }
    match (&filter.project, projects.is_empty()) {
        (Some(project), true) => page.line(format!("project: {project}")),
        (None, true) => {}
        (_, false) => page.line(format!("projects: {}", projects.join(", "))),
    }
    let lacking = [
        (read.lacking.stages, "do not say where their time went"),
        (read.lacking.threads, "lack the threads they were granted"),
    ];
    let mut lacking: Vec<String> = (lacking.iter())
        .filter(|(runs, _)| *runs > 0)
        .map(|(runs, what)| format!("{runs} {what}"))
        .collect();
    // The number that the sum of the core time says it leaves out, so no reader sees two for it.
    if read.lacking.core_targets > 0 {
        let of = of_targets(read.lacking.core_targets);
        lacking.push(format!("{of} lack their core time"));
    }
    if !lacking.is_empty() {
        page.line(format!("of these runs, {}", lacking.join(", ")));
    }
    if !told.skipped.is_empty() {
        let skipped = told.skipped.join(", ");
        page.line(format!(
            "this fastgate does not know, and skipped: {skipped}"
        ));
    }
}

/// Where the runs were read.
pub(super) fn place(told: &Told) -> String {
    match told.kind {
        Kind::Store => "this machine's store".to_owned(),
        Kind::Export => format!("the export {}", told.path.display()),
    }
}

pub(super) fn three_numbers(page: &mut Page, cost: &Cost) {
    let used = maybe(cost.utilisation, percent);
    let (core, wall) = (time_of_targets(&cost.core), time(&cost.wall));
    page.line(format!(
        "core time {core}, from command to verdict {wall}, granted threads used {used}"
    ));
    if cost.container_service {
        page.line("Core time excludes containers outside the run's process tree.");
    }
}

pub(super) const STAGES: [Column; 3] = [
    Column::Words("stage"),
    Column::Number("time"),
    Column::Number("share"),
];

/// Each stage in words, its time and its share. The time of the runs that did not say theirs is a
/// stage of its own, so no other one says that it lacks them.
pub(super) fn stage_rows(stages: &[Stage]) -> Vec<Vec<String>> {
    let row = |stage: &Stage| {
        let name = match stage.stage {
            "ready" => "got ready",
            other => other,
        };
        vec![
            name.to_owned(),
            known(&stage.time),
            maybe(stage.share, percent),
        ]
    };
    stages.iter().map(row).collect()
}

fn results(page: &mut Page, summary: &Summary) {
    let columns = [
        Column::Words("result"),
        Column::Number("runs"),
        Column::Number("time"),
    ];
    let rows: Vec<_> = (summary.results.iter())
        .map(|r| {
            vec![
                r.result.replace('_', " "),
                r.runs.to_string(),
                time(&r.time),
            ]
        })
        .collect();
    page.table("How the runs ended", &columns, &rows);
}

/// What a run waited for, in words and with the queue's own word.
pub(super) fn waited_for(kind: Option<&str>) -> String {
    match kind {
        Some(kind) => match for_what(kind) {
            Some(words) => format!("{words} ({kind})"),
            None => kind.to_owned(),
        },
        None => "for something not recorded".to_owned(),
    }
}

fn waits(page: &mut Page, summary: &Summary) {
    let columns = [
        Column::Words("waited"),
        Column::Number("runs"),
        Column::Number("time"),
    ];
    let rows: Vec<_> = (summary.waits.iter())
        .map(|w| {
            vec![
                waited_for(w.kind.as_deref()),
                w.runs.to_string(),
                time(&w.time),
            ]
        })
        .collect();
    page.table("What the runs waited for the longest", &columns, &rows);
}

/// A count with its share of all of them, `3 (6%)`.
pub(super) fn part_of(part: usize, all: usize) -> String {
    match part {
        0 => "0".to_owned(),
        // Both are far below what a float holds.
        #[allow(clippy::cast_precision_loss)]
        _ => format!("{part} ({})", percent(part as f64 / all as f64)),
    }
}

/// The title, the columns and the rows of the table of targets.
pub(super) fn targets(
    targets: &[OfTarget],
    in_all: usize,
    several: bool,
) -> (String, Vec<Column>, Vec<Vec<String>>) {
    let columns = [
        Column::Words("check"),
        Column::Words("kind"),
        Column::Number("ran"),
        Column::Number("reused"),
        Column::Number("failed"),
        Column::Number("time"),
        Column::Number("waited"),
        Column::Number("built"),
        Column::Number("tested"),
        // How many of its runs do not say those three.
        Column::Number("without parts"),
        Column::Number("core time"),
        Column::Number("most memory"),
    ];
    let row = |t: &OfTarget| {
        vec![
            t.target.clone(),
            t.kind.clone().unwrap_or_default(),
            t.ran.to_string(),
            part_of(t.reused, t.reused + t.ran),
            part_of(t.failed, t.ran),
            time(&t.time),
            mostly(&t.waited),
            mostly(&t.built),
            mostly(&t.tested),
            t.tested.unknown().to_string(),
            time(&t.core),
            maybe(t.peak_bytes, bytes),
        ]
    };
    let rows: Vec<_> = targets.iter().map(row).collect();
    let projects = targets.iter().map(|t| &t.project);
    let (columns, rows) = of_project(several, &columns, rows, projects);
    let title = format!(
        "The checks that ran the longest, {} of {in_all}. Those of one run work side by side, so their times add up to more than the runs took",
        targets.len(),
    );
    (title, columns, rows)
}

fn longest(page: &mut Page, runs: &[RunRow], several: bool) {
    let columns = [
        Column::Words("ID"),
        Column::Words("started"),
        Column::Words("result"),
        Column::Number("time"),
        Column::Number("waited"),
        Column::Words("command"),
    ];
    let rows: Vec<_> = runs.iter().map(run_row).collect();
    let projects = runs.iter().map(|run| &run.project);
    let (columns, rows) = of_project(several, &columns, rows, projects);
    page.table("The runs that took the longest", &columns, &rows);
}

/// The table with the project of each row at its left, when the rows can be of `several`.
pub(super) fn of_project<'a>(
    several: bool,
    columns: &[Column],
    mut rows: Vec<Vec<String>>,
    projects: impl Iterator<Item = &'a String>,
) -> (Vec<Column>, Vec<Vec<String>>) {
    let mut columns = columns.to_vec();
    if several {
        columns.insert(0, Column::Words("project"));
        for (row, project) in rows.iter_mut().zip(projects) {
            row.insert(0, project.clone());
        }
    }
    (columns, rows)
}

fn run_row(run: &RunRow) -> Vec<String> {
    vec![
        id(run).to_owned(),
        moment(run.started_ms),
        run.result.replace('_', " "),
        duration(run.whole_ms),
        maybe(run.waited_ms, duration),
        command(run),
    ]
}

/// The ID to ask about the run with.
pub(super) fn id(run: &RunRow) -> &str {
    run.short_id.as_deref().unwrap_or(&run.run_id)
}

/// The command as it was typed, or the part of it that is kept.
pub(super) fn command(run: &RunRow) -> String {
    match &run.args {
        Some(args) if args.is_empty() => run.command.clone(),
        Some(args) => format!("{} {}", run.command, args.join(" ")),
        None => format!("{} (its arguments are not kept)", run.command),
    }
}
