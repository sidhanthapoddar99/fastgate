//! The targets of one run: those that ran and why, and those whose earlier pass stood in.

use super::super::kept::Kept;
use super::super::page::{Column, Page, maybe};
use fastgate_analyze::{Ran, Story};
use fastgate_base::format::{bytes, duration};

pub(super) fn all(page: &mut Page, story: &Story, kept: &Kept) {
    that_ran(page, story);
    if !kept.again.is_empty() {
        page.part("Why they ran again");
        for again in &kept.again {
            page.line(format!("  {}: {}", again.target, again.why));
        }
    }
    reused(page, story);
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
            ms(waited(t)),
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

/// For the lock of another command's build, and for a build that served several targets of the run.
fn waited(t: &Ran) -> Option<u64> {
    Some(t.lock_wait_ms? + t.build_wait_ms?)
}

/// The rest of its time. Tests can run while the build goes on, so there can be less than none.
fn other(t: &Ran) -> Option<u64> {
    Some((t.time_ms).saturating_sub(waited(t)? + t.built_ms? + t.tested_ms?))
}
