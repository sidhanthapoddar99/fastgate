//! The words of this page: times that are only about right, runs by name, and the queue's reasons
//! as a person would say them.

use crate::cx::Cx;
use crate::fmt;
use crate::say::fitting;
use fastgate_status::{QueueView, Running, Waiting};

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;

/// A time to come, at most 7 cells: `~28s`, `~2m 36s`, `~14m`, `~1h 05m`. Rounded up, so it and
/// the time so far add up to the usual time.
pub(super) fn about(ms: u64) -> String {
    format!("~{}", rough(ms.div_ceil(1000).max(1) * 1000))
}

/// Seconds say nothing from ten minutes on.
pub(super) fn rough(ms: u64) -> String {
    match ms {
        0..1_000 => "0s".into(),
        1_000..MINUTE => format!("{}s", ms / 1000),
        MINUTE..600_000 => fmt::took(ms),
        600_000..HOUR => format!("{}m", ms / MINUTE),
        _ => fmt::took(ms),
    }
}

/// `! 11s over`, in as many cells as there are.
pub(super) fn over(ms: u64, room: usize) -> String {
    let coarse = match ms {
        0..MINUTE => rough(ms),
        MINUTE..HOUR => format!("{}m", ms / MINUTE),
        _ => format!("{}h", ms / HOUR),
    };
    fitting(
        &[format!("! {} over", rough(ms)), format!("! {coarse} over")],
        room,
    )
}

/// `studio · api in slot-3`.
pub(super) fn full_name(cx: &Cx<'_>, project: &str, target: &str, worktree: &str) -> String {
    let names = &cx.facts.names;
    format!(
        "{} · {target}{}",
        names.project(project),
        names.within(worktree)
    )
}

pub(super) fn running(cx: &Cx<'_>, r: &Running) -> String {
    full_name(cx, &r.project, &r.target, &r.worktree.to_string_lossy())
}

pub(super) fn waiting(cx: &Cx<'_>, w: &Waiting) -> String {
    full_name(cx, &w.project, &w.target, &w.worktree.to_string_lossy())
}

/// The run with this ID by its name.
pub(super) fn named(cx: &Cx<'_>, q: &QueueView, id: &str) -> Option<String> {
    let runs = q.running.iter().find(|r| r.run == id);
    let name = runs.map(|r| running(cx, r));
    name.or_else(|| {
        q.waiting
            .iter()
            .find(|w| w.run == id)
            .map(|w| waiting(cx, w))
    })
}

/// The queue's own reason, with the names of the runs in place of their IDs, and
/// without the signs and names that only a log needs.
pub(super) fn reason(cx: &Cx<'_>, q: &QueueView, why: &str) -> String {
    let ids = q.running.iter().map(|r| r.run.as_str());
    let mut text = why.to_owned();
    for id in ids.chain(q.waiting.iter().map(|w| w.run.as_str())) {
        let said = format!("run {id}");
        if text.contains(&said)
            && let Some(name) = named(cx, q, id)
        {
            text = text.replace(&said, &name);
        }
    }
    text.replace("memory PSI full avg10", "memory pressure")
        .replace('`', "")
}
