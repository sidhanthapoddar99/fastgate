//! `fastgate analyze run <ID>` as text: why the run took that long, or why it failed.

mod targets;

use super::kept::Kept;
use super::page::{Column, Page, count, maybe, moment};
use super::source::{Kind, Told};
use super::summary::{STAGES, id, stage_rows, three_numbers, written};
use fastgate_analyze::{Behind, End, Failure, Grant, Holder, Later, RunRow, Step, Story, Usual};
use fastgate_base::format::{self, bytes, duration};
use fastgate_status::wait::for_what;

pub(super) fn text(told: &Told, story: &Story, kept: &Kept) -> String {
    let mut page = Page::default();
    about(&mut page, told, story);
    went(&mut page, story);
    match &story.end {
        Some(end) => ended(&mut page, end),
        None if story.targets.is_empty() => {}
        None => page.part("What set its end: unknown, because not every check says when it ran"),
    }
    targets::all(&mut page, story, kept);
    if let Some(usual) = &story.usual {
        against_usual(&mut page, usual);
    }
    failed(&mut page, &story.failures);
    if let Some(later) = &story.later {
        after(&mut page, later);
    }
    files(&mut page, told, kept);
    page.into_text()
}

fn about(page: &mut Page, told: &Told, story: &Story) {
    let about = &story.about;
    let run = &about.run;
    let how = run.result.replace('_', " ");
    page.line(format!(
        "run {} (internal ID {}): {how}, exit {}, after {}",
        id(run),
        run.run_id,
        about.exit,
        duration(run.whole_ms)
    ));
    page.line(format!("  fastgate {}", run.command()));
    let worktree = about.worktree.as_deref();
    let commit = about.commit.as_deref().map(|c| c.get(..12).unwrap_or(c));
    page.line(format!(
        "  project {}, worktree {}, commit {}",
        run.project,
        maybe(worktree, str::to_owned),
        maybe(commit, str::to_owned)
    ));
    page.line(match about.uncommitted {
        None => "  uncommitted files: unknown".to_owned(),
        Some(0) => "  no uncommitted file".to_owned(),
        Some(files) => format!("  {}", count(files as usize, "uncommitted file")),
    });
    page.line(format!(
        "  {} to {}, started by {}, fastgate {}",
        moment(run.started_ms),
        moment(about.ended_ms),
        about.started_by.label(),
        about.fastgate
    ));
    if let Some(edited) = &about.edited {
        page.line(format!("  {edited}"));
    }
    if told.kind == Kind::Export {
        page.line(format!("  from the export {}", told.path.display()));
    }
}

fn went(page: &mut Page, story: &Story) {
    let (about, grant) = (&story.about, &story.grant);
    page.table("Where its time went", &STAGES, &stage_rows(&story.stages));
    let waited = about.wait_kind.as_deref().and_then(for_what);
    if let Some(reason) = &about.wait_reason {
        page.line(format!(
            "  it waited {}: {reason}",
            waited.unwrap_or("in line")
        ));
    }
    if let Some(behind) = &story.behind {
        waited_behind(page, behind);
    }
    page.line("");
    three_numbers(page, &story.cost);
    written(page, &story.written);
    let (threads, when) = granted(grant);
    page.line(format!(
        "threads: {} used on average of {threads} granted{when}; memory: {} at most in one check{}, {} granted",
        maybe(grant.threads_used, |n| format!("{n:.1}")),
        maybe(grant.peak_bytes, bytes),
        (grant.peak_target.as_ref()).map_or_else(String::new, |t| format!(" ({t})")),
        maybe(grant.memory_bytes, bytes),
    ));
}

/// How many threads the run had, and when. A run whose threads can have changed unseen says only on
/// how many it started.
pub(super) fn granted(grant: &Grant) -> (String, &'static str) {
    match (grant.threads_allowed, grant.threads) {
        (Some(allowed), _) => (format::threads(allowed), ""),
        (None, Some(start)) => (start.to_string(), " at its start"),
        (None, None) => ("unknown".to_owned(), ""),
    }
}

fn waited_behind(page: &mut Page, behind: &Behind) {
    if behind.runs.is_empty() {
        page.line("  no run that is kept here had threads meanwhile");
        return;
    }
    let row = |holder: &Holder| {
        vec![
            id(&holder.run).to_owned(),
            holder.run.project.clone(),
            holder.run.command(),
            holder.threads.to_string(),
            maybe(holder.memory_bytes, bytes),
            duration(holder.together_ms),
        ]
    };
    let columns = [
        Column::Words("run"),
        Column::Words("project"),
        Column::Words("command"),
        Column::Number("threads"),
        Column::Number("memory"),
        Column::Number("of the wait"),
    ];
    let title = format!(
        "Who had been granted threads while it waited, {} of {}",
        count(behind.runs.len(), "run"),
        behind.in_all
    );
    page.table(
        title,
        &columns,
        &behind.runs.iter().map(row).collect::<Vec<_>>(),
    );
}

fn ended(page: &mut Page, end: &End) {
    page.part("What set its end");
    for step in &end.way {
        page.line(format!("  {}", way(step)));
    }
    if let Some(before) = &end.before {
        page.line(format!(
            "  {} ended {} before the last one, so a faster last check alone saves no more than that",
            before.target,
            duration(before.earlier_ms)
        ));
    }
}

/// `2.0s to 1m04s: api, waited for a lock 1.0s, built 20s, tested 41s`.
fn way(step: &Step) -> String {
    let mut said = format!(
        "{} to {}: {}",
        duration(step.start_ms),
        duration(step.end_ms),
        step.target
    );
    let parts = [
        ("waited for a lock", step.lock_wait_ms),
        ("built", step.built_ms),
        ("tested", step.tested_ms),
    ];
    for (what, ms) in parts {
        if let Some(ms) = ms.filter(|ms| *ms > 0) {
            said.push_str(&format!(", {what} {}", duration(ms)));
        }
    }
    if step.only_build {
        said.push_str(", a build that the next one needed too");
    }
    said
}

fn against_usual(page: &mut Page, usual: &Usual) {
    let than = |this: u64, usual: u64| match this.cmp(&usual) {
        std::cmp::Ordering::Greater => format!("{} longer", duration(this - usual)),
        std::cmp::Ordering::Less => format!("{} shorter", duration(usual - this)),
        std::cmp::Ordering::Equal => "the same".to_owned(),
    };
    let title = format!(
        "Against its usual, the middle of the last {} green runs of the same command, without the wait in line",
        usual.runs
    );
    let columns = [
        Column::Words(""),
        Column::Number("usual"),
        Column::Number("this run"),
        Column::Words(""),
    ];
    let whole = vec![
        "the whole run".to_owned(),
        duration(usual.time_ms),
        maybe(usual.this_ms, duration),
        (usual.this_ms).map_or_else(String::new, |this| than(this, usual.time_ms)),
    ];
    let targets = usual.targets.iter().map(|t| {
        vec![
            t.target.clone(),
            duration(t.usual_ms),
            duration(t.this_ms),
            than(t.this_ms, t.usual_ms),
        ]
    });
    let rows: Vec<_> = std::iter::once(whole).chain(targets).collect();
    page.table(title, &columns, &rows);
}

fn failed(page: &mut Page, failures: &[Failure]) {
    if failures.is_empty() {
        return;
    }
    page.part(format!("What failed, {}", count(failures.len(), "cause")));
    for failure in failures {
        let mut first = match failure.target.as_str() {
            "" => "before any check".to_owned(),
            target => target.to_owned(),
        };
        if let Some(case) = &failure.case {
            first.push_str(&format!("  {case}"));
        }
        if failure.cases > 1 {
            let more = usize::try_from(failure.cases - 1).unwrap_or(usize::MAX);
            first.push_str(&format!(" and {} more", count(more, "case")));
        }
        if let Some(location) = &failure.location {
            first.push_str(&format!("  {location}"));
        }
        page.line(format!("  {first}"));
        for line in &failure.cause {
            page.line(format!("      {line}"));
        }
        page.line(format!("    {}", before(failure)));
        if let Some(rerun) = &failure.rerun {
            page.line(format!("    run it again: {rerun}"));
        }
    }
}

fn before(failure: &Failure) -> String {
    let Some(runs) = failure.earlier_runs else {
        return "its cause is not known, so neither is whether it failed so before".to_owned();
    };
    match (&failure.first, &failure.last) {
        (Some(first), Some(last)) => format!(
            "{} failed so before, since {} ({}), last {} ({})",
            count(runs, "kept run"),
            moment(first.started_ms),
            id(first),
            moment(last.started_ms),
            id(last)
        ),
        _ => "no kept run failed so before".to_owned(),
    }
}

fn after(page: &mut Page, later: &Later) {
    page.part("What came next in its worktree");
    let said = |run: &RunRow| {
        let how = run.result.replace('_', " ");
        format!("{} at {}, {how}", id(run), moment(run.started_ms))
    };
    match &later.next {
        Some(next) => page.line(format!("  the same command next: {}", said(next))),
        None => page.line("  the same command did not run again"),
    }
    if let Some(green) = &later.green {
        page.line(format!("  its first green run: {}", said(green)));
    }
}

fn files(page: &mut Page, told: &Told, kept: &Kept) {
    match (&kept.report, &kept.log) {
        (None, None) if told.kind == Kind::Export => {}
        (None, None) => {
            page.line("");
            page.line(if kept.older {
                crate::runview::retained::OLDER
            } else {
                "Its report and log are no longer kept."
            });
        }
        (report, log) => {
            page.part("Its files");
            let files = [("report", report), ("log", log)];
            for (what, path) in files
                .iter()
                .filter_map(|(what, p)| Some((what, p.as_ref()?)))
            {
                page.line(format!("  {what:<6} {}", path.display()));
            }
        }
    }
}
