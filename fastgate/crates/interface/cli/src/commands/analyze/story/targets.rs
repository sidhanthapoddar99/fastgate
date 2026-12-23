//! The targets of one run: those that ran and why, and those whose earlier pass stood in.

use super::super::kept::Kept;
use super::super::page::{Column, Page, maybe};
use fastgate_analyze::{Ran, Story};
use fastgate_base::format::{bytes, duration};

pub(super) fn all(page: &mut Page, story: &Story, kept: &Kept) {
    that_ran(page, story);
    ran_again(page, story, kept);
    reused(page, story);
}

/// In the words of the report where it tells, and else in those of the records.
fn ran_again(page: &mut Page, story: &Story, kept: &Kept) {
    let told = |target: &str| kept.again.iter().any(|again| again.target == target);
    let recorded = story.targets.iter().filter(|t| !told(&t.target));
    let recorded = recorded.filter_map(|t| Some((&t.target, t.why_ran.as_ref()?.in_full())));
    let reported = (kept.again.iter()).map(|again| (&again.target, again.why.clone()));
    let lines: Vec<_> = reported.chain(recorded).collect();
    if lines.is_empty() {
        return;
    }
    page.part("Why they ran again");
    for (target, why) in lines {
        page.line(format!("  {target}: {why}"));
    }
}

fn that_ran(page: &mut Page, story: &Story) {
    let columns = [
        Column::Words("target"),
        Column::Words("kind"),
        Column::Words("result"),
        Column::Number("started"),
        Column::Number("time"),
        Column::Number("waited"),
        Column::Number("built"),
        Column::Number("tested"),
        Column::Number("other"),
        Column::Number("core time"),
        Column::Number("threads"),
        Column::Number("most memory"),
        Column::Number("cases"),
    ];
    let ms = |ms: Option<u64>| maybe(ms, duration);
    let row = |t: &Ran| {
        let judged = t
            .passed
            .zip(t.failed)
            .map(|(passed, failed)| passed + failed);
        vec![
            t.target.clone(),
            t.kind.clone(),
            t.status.replace('_', " "),
            ms(t.start_ms),
            duration(t.time_ms),
            ms(t.waited_ms),
            ms(t.built_ms),
            ms(t.tested_ms),
            ms(other(t)),
            ms(t.core_ms),
            maybe(t.threads_used, |n| format!("{n:.1}")),
            maybe(t.peak_bytes, bytes),
            maybe(judged, |n| n.to_string()),
        ]
    };
    let rows: Vec<_> = story.targets.iter().map(row).collect();
    page.table("The targets that ran", &columns, &rows);
    for target in &story.targets {
        if let Some(waited) = target.broker_wait_ms.filter(|ms| *ms > 0) {
            page.line(format!(
                "  {} waited {} for connections to the test database that other runs held",
                target.target,
                duration(waited)
            ));
        }
    }
}

fn reused(page: &mut Page, story: &Story) {
    let rows: Vec<_> = (story.reused.iter())
        .map(|pass| {
            let origin = (pass.origin_short_id.clone())
                .unwrap_or_else(|| format!("no kept run ({})", pass.origin));
            vec![pass.target.clone(), origin, maybe(pass.saved_ms, duration)]
        })
        .collect();
    let columns = [
        Column::Words("target"),
        Column::Words("from the run"),
        Column::Number("time there"),
    ];
    page.table("The passes it reused", &columns, &rows);
}

/// The rest of its time. Tests can run while the build goes on, so there can be less than none.
fn other(t: &Ran) -> Option<u64> {
    Some((t.time_ms).saturating_sub(t.waited_ms? + t.built_ms? + t.tested_ms?))
}
