//! What `?` says on this page: why a value of the selected row is not known, how its estimates
//! were worked out, and the words of the page.

use super::live::{self, Left, Starts};
use super::row::wait::starts;
use super::{Row, say};
use crate::cx::Cx;
use crate::fmt;
use fastgate_status::{QueueView, Running, Waiting};

pub(super) const ABOUT: &str = "What runs on this machine right now, from every project and \
    worktree, and what waits in line. The numbers are read again about once a second.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Usual time",
        "The middle of the target's last full runs, or of those with the same filter for a run \
         that has one. The bar fills as the run comes near it.",
    ),
    (
        "Left",
        "The usual time less the time so far. `over` means that it has passed it, which is not \
         a fault by itself.",
    ),
    (
        "By",
        "Who started it: an agent such as Claude Code, you at a terminal, a CI server or a \
         script.",
    ),
    (
        "Waiting",
        "Runs wait in line so that they never overload the machine. The first in line starts as \
         soon as what it needs is free.",
    ),
    ("Cores", "How many cores the run keeps busy now."),
    (
        "Share",
        "How many threads, such as tests, the run may start at once. It is no hard limit: a test \
         can start programs of its own, so a run can use more cores than its share. A run gets \
         less than the others when they hold the rest, when its project has a [share], or when \
         it asks for no more, as threads in its target's settings says. Most test tools keep the \
         share that they start with.",
    ),
    (
        "Holds and uses",
        "A run holds the threads and the memory that it was given until it ends, also what it \
         does not use. What fastgate leaves to your other programs stands in Setup, under \
         reserve.",
    ),
    (
        "stuck",
        "The command that started the run is gone, and the run still holds its room.",
    ),
];

type Said = Vec<(String, String)>;

pub(super) fn row(cx: &Cx<'_>, row: Option<Row<'_>>) -> Said {
    let mut said = Said::new();
    if let Ok(q) = cx.queue() {
        match row {
            Some(Row::Run(r)) => running(q, r, &mut said),
            Some(Row::Wait(w)) => waiting(cx, q, w, &mut said),
            Some(Row::Unread(_) | Row::Ended(_)) | None => {}
        }
        for entry in &q.damaged {
            let text = format!("{}: {}", entry.run, entry.why);
            said.push(("Cannot be read".into(), text));
        }
    }
    machine(cx, &mut said);
    said
}

fn running(q: &QueueView, r: &Running, said: &mut Said) {
    let mut add = |name: &str, text: String| said.push((name.into(), text));
    match (live::left(r, 0), r.usual_ms) {
        // The queue keeps the time of one target at a time.
        (Left::Unknown, None) if live::is_several(r) => add(
            "Left",
            "It has several targets, so no usual time is kept for it. Details has the usual time \
             of each target."
                .into(),
        ),
        (Left::Unknown, None) if r.filter.is_some() => add(
            "Left",
            "No run with the same filter has ended here yet, so its usual time is not known. The \
             time of the whole target would say nothing of it."
                .into(),
        ),
        (Left::Unknown, None) => add(
            "Left",
            "This target has not finished often enough here to have a usual time.".into(),
        ),
        (Left::For(ms), Some(usual)) => add(
            "Left",
            format!(
                "It usually takes {}, so it should end in {}. It is an estimate.",
                say::rough(usual),
                say::about(ms)
            ),
        ),
        _ => {}
    }
    if let Some(text) = spare(r) {
        add("Room", text);
    }
    if r.cpu_threads.is_none() {
        let why = if q.containment == "systemd" {
            "The processor time of a run needs two readings, and its counter must be readable."
        } else {
            "On this machine the use of one run cannot be measured. Setup says why."
        };
        add("Cores", format!("{}: {why}", fmt::UNKNOWN));
    }
    if r.memory_now.is_none() {
        let why = "the memory of this run could not be read.";
        add("Memory", format!("{}: {why}", fmt::UNKNOWN));
    }
}

/// A run that holds much more than it uses keeps others waiting, and a person can change that.
fn spare(r: &Running) -> Option<String> {
    let used = r.cpu_threads?;
    let little = r.threads > 1 && used * 2.0 < f64::from(r.threads);
    // A label with a space is no target, so it has no setting of its own.
    (r.charged && little && !r.target.contains(' ')).then(|| {
        format!(
            "It holds {} threads and uses {}. If that is usual, a smaller threads in \
             [target.{}] of its boundary's file lets other runs start sooner.",
            r.threads,
            fmt::threads(used),
            r.target
        )
    })
}

fn waiting(cx: &Cx<'_>, q: &QueueView, w: &Waiting, said: &mut Said) {
    said.push(("Why it waits".into(), say::reason(cx, q, &w.why)));
    let mut text = starts(q, w, live::gone(q, cx.now_ms));
    if matches!(live::starts(w, 0), Starts::In(_)) {
        text.push_str(". A run can take longer, and other programs can take room too.");
    }
    said.push(("Starts".into(), text));
}

/// The key numbers that are not known, when the part they come from was read.
fn machine(cx: &Cx<'_>, said: &mut Said) {
    if let Ok(m) = cx.machine() {
        if m.busy_threads.is_none() && m.notes.is_empty() {
            let text = "unknown: the first reading has nothing to compare with.";
            said.push(("Processor".into(), text.into()));
        }
        said.extend(m.notes.iter().map(|n| ("The machine".into(), n.clone())));
    }
    if let Ok(share) = cx.share()
        && share.unmeasured > 0
    {
        let runs = fmt::count(u64::from(share.unmeasured), "run", "runs");
        let text = format!("at least: {runs} could not be measured.");
        said.push(("fastgate's part".into(), text));
    }
    match cx.disk_rate() {
        Ok(None) => said.push((
            "Writing to disk".into(),
            "unknown: a speed needs two readings.".into(),
        )),
        Err(gap) if cx.disks().is_ok() => {
            said.push(("Writing to disk".into(), format!("unknown: {}.", gap.why())));
        }
        _ => {}
    }
}
