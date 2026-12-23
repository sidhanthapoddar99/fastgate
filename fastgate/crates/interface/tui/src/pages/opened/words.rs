//! What a run says of itself in a few words, the same in the list of runs and in an opened one.

use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::{Silent, run_name};
use crate::say;
use fastgate_status::{CommandFailure, CommandRun};

/// `harbor gate in slot-3, Fri 16:48, by Codex`.
pub(crate) fn title(cx: &Cx<'_>, run: &CommandRun) -> String {
    let names = &cx.facts.names;
    let by = say::starter::by(&run.started_by).map(|by| format!(", {by}"));
    format!(
        "{} {} in {}, {}{}",
        names.project(&run.project),
        run_name(run),
        names.worktree(&run.worktree),
        say::moment(&cx.facts.time, run.started_ms),
        by.unwrap_or_default()
    )
}

/// Which tests a failure stands for: `a::b and 2 more tests`. `None`: no single test.
pub(crate) fn tests_of(failure: &CommandFailure) -> Option<String> {
    let name = failure.case_id.as_deref()?;
    Some(match failure.same_cause {
        0 => name.to_owned(),
        more => format!("{name} and {}", fmt::count(more.into(), "more", "more")),
    })
}

/// What the run waited for, after a time. `None`: nothing to say.
pub(crate) fn held_by(run: &CommandRun) -> Option<&'static str> {
    fastgate_status::wait::for_what(run.wait_kind.as_deref()?)
}

/// The time that the reused targets took when they last ran, and whether some of it is missing.
/// `None`: all of it is.
pub(crate) fn saved(run: &CommandRun) -> Option<(u64, bool)> {
    let known: Vec<u64> = run.reused.iter().filter_map(|r| r.saved_ms).collect();
    (!known.is_empty()).then(|| (known.iter().sum(), known.len() < run.reused.len()))
}

/// `web, vector, types`.
pub(crate) fn reused_names(run: &CommandRun) -> String {
    let names: Vec<&str> = run.reused.iter().map(|r| r.target.as_str()).collect();
    names.join(", ")
}

/// What is said of a run that broke and kept no cause.
pub(crate) fn no_cause(run: &CommandRun) -> &'static str {
    match run.result.as_str() {
        fastgate_status::outcome::NOT_RUN => "Why it could not run was not kept.",
        _ => "No cause and no file was kept for it.",
    }
}

/// What happened to a run that was stopped before it told what it did.
pub(crate) fn stopped(run: &CommandRun, silent: Silent) -> String {
    match silent {
        Silent::After(ms) => format!("It ran {}, then was stopped", fmt::took(ms)),
        Silent::BeforeWork => "It was stopped before any target ran".into(),
        Silent::Unknown => format!("It was stopped after {}", fmt::took(run.whole_ms)),
    }
}

/// What its record lacks because of that. `None` when it had nothing to record yet.
pub(crate) fn missing(run: &CommandRun, silent: Silent) -> Option<&'static str> {
    match (silent, run.targets.is_empty()) {
        (Silent::BeforeWork, _) => None,
        (_, true) => Some("its targets and their times were not recorded"),
        (_, false) => Some("its tests and what it wrote were not recorded"),
    }
}
