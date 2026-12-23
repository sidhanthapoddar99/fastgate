//! The kept run that a person or an agent names by its short ID, by its internal ID or by the name
//! of its log folder. Every command that takes a run's ID asks here, so one ID means one run.

use crate::frame::spec::Failure;
use crate::runview;
use fastgate_analytics::Reader;
use fastgate_analytics::commands::{Command, SHORT_ID_LEAST, SHORT_ID_LEN, find, is_short_id};
use fastgate_diag::{Diagnostic, codes::cli::RUN_NOT_NAMED};
use fastgate_workspace::config::Loaded;

/// How many of the runs that fit an ID are named.
const LISTED: usize = 10;

/// The one run of this project that `asked` names. `None` when the history holds none: such a run
/// can still have left files under its internal ID.
pub(crate) fn of_project(loaded: &Loaded, asked: &str) -> Result<Option<Command>, Failure> {
    fastgate_base::RunId::new(asked)?;
    let (project, reader) = runview::history(loaded)?;
    match reader {
        Some(reader) => Ok(one(&reader, Some(project.as_str()), asked)?),
        None => Ok(None),
    }
}

/// The one run that `asked` names, of `project` or of all of them, or `None` when no kept run fits.
/// A run of another project is an error that says so, and more than one an error that lists them,
/// because a guess would tell of another run than the one that was meant.
pub(crate) fn one(
    reader: &Reader,
    project: Option<&str>,
    asked: &str,
) -> fastgate_diag::Result<Option<Command>> {
    if is_short_id(asked) && asked.len() < SHORT_ID_LEAST {
        let why = format!(
            "{asked} is too short: a run's ID has {SHORT_ID_LEN} characters, and at least the \
             first {SHORT_ID_LEAST} are needed"
        );
        return Err(Diagnostic::error(&RUN_NOT_NAMED, why).boxed());
    }
    let found = find(reader, asked)?;
    let (mut ours, others): (Vec<_>, Vec<_>) =
        (found.into_iter()).partition(|run| project.is_none_or(|project| run.project == project));
    if ours.len() > 1 {
        return Err(ambiguous(asked, &ours).boxed());
    }
    if let (true, Some(other)) = (ours.is_empty(), others.first()) {
        let why = format!("no kept run of this project has the ID {asked}");
        let fault = Diagnostic::error(&RUN_NOT_NAMED, why);
        let other = format!("another project has one, {}", described(other));
        return Err(fault.note(other).boxed());
    }
    Ok(ours.pop())
}

fn ambiguous(asked: &str, found: &[Command]) -> Diagnostic {
    let fault = Diagnostic::error(
        &RUN_NOT_NAMED,
        format!(
            "{} kept runs have an ID that starts with {asked}",
            found.len()
        ),
    );
    let listed = found.iter().take(LISTED).map(described);
    let mut fault = listed.fold(fault, Diagnostic::note);
    if found.len() > LISTED {
        fault = fault.note(format!("and {} more", found.len() - LISTED));
    }
    fault
}

/// That no kept run fits `asked`.
pub(crate) fn none(asked: &str) -> Diagnostic {
    Diagnostic::error(&RUN_NOT_NAMED, format!("no kept run has the ID {asked}"))
}

/// `4f2a9c01d7be: run in shop, 2 hours ago`.
fn described(run: &Command) -> String {
    let id = run.short_id.as_deref().unwrap_or(&run.id);
    let age = super::status::age(run.started_ms);
    format!("{id}: {} in {}, {age}", run.command, run.project)
}
