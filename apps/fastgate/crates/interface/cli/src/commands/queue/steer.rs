//! Cancel a queue registration or every run of a project.

use super::open;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_base::RunId;
use fastgate_diag::Diagnostic;
use fastgate_queue::{Cancelled, Reached};
use fastgate_store::ProjectId;
pub(super) fn cancel(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (_home, queue, warnings) = open()?;
    let done = if let Some(project) = m.get_one::<String>("project") {
        queue.cancel_project(ProjectId::explicit(project)?.as_str())?
    } else if let Some(run) = m.get_one::<String>("run") {
        vec![queue.cancel(&RunId::new(run)?)?]
    } else {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::cli::USAGE,
            "name a run or --project",
        )
        .into());
    };
    let mut text: String = done.iter().map(line).collect();
    if done.is_empty() {
        text.push_str("nothing of the project waits or runs\n");
    }
    Ok(Outcome::new()
        .text(text)
        .diagnostics(warnings)
        .field("cancel", &done)
        .next("fastgate queue"))
}

fn line(c: &Cancelled) -> String {
    let run = &c.run;
    match &c.reached {
        Reached::Waiter => format!("run {run} leaves the queue\n"),
        Reached::BeforeLaunch => format!("run {run} is cancelled before its command starts\n"),
        #[cfg(target_os = "linux")]
        Reached::Scope { name } => {
            format!("run {run}: retirement requested for slice {name}\n")
        }
        #[cfg(target_os = "linux")]
        Reached::Group { leader } => {
            format!("run {run}: retirement requested for process group {leader}\n")
        }
        Reached::Job { name } => {
            format!("run {run}: retirement requested for job object {name}\n")
        }
        Reached::Session { leader } => {
            format!("run {run}: retirement requested for session {leader}\n")
        }
        #[cfg(not(target_os = "linux"))]
        Reached::Requested => {
            format!("run {run}: cancellation requested, awaiting acknowledgement\n")
        }
        Reached::Ended => format!("run {run}'s command had already ended\n"),
    }
}
