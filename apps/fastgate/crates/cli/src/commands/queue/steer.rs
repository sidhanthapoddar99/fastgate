//! `fastgate queue hold | release | cancel`: steer what waits and runs. A hold keeps a waiting
//! run, or every run of a project, from starting until it is released. A cancel makes a waiting run
//! leave the queue, and ends a running run's command through the scope it runs in. The queue looks
//! at each run and marks it in one step, so a run that starts meanwhile is never missed.

use super::open;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_diag::Diagnostic;
use fastgate_queue::{Cancelled, Mark, Reached, RunId};
use fastgate_store::ProjectId;
use serde::Serialize;

/// The run or project the arguments name.
fn target(m: &ArgMatches) -> Result<Mark, Failure> {
    if let Some(p) = m.get_one::<String>("project") {
        return Ok(Mark::Project(ProjectId::explicit(p)?.as_str().to_owned()));
    }
    let Some(r) = m.get_one::<String>("run") else {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::cli::USAGE,
            "name a run or --project",
        )
        .into());
    };
    Ok(Mark::Run(RunId::new(r)?))
}

#[derive(Debug, Serialize)]
struct Steered {
    run: Option<String>,
    project: Option<String>,
    /// For a release: whether a hold was there.
    was_held: Option<bool>,
}

pub fn hold(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (_home, queue, warnings) = open()?;
    let mark = target(m)?;
    queue.hold(&mark)?;
    let (text, next) = match &mark {
        Mark::Run(run) => (
            format!("run {run} is held; it starts once released\n"),
            format!("fastgate queue release {run}"),
        ),
        Mark::Project(p) => (
            format!("every run of project {p} is held, now and later, until released\n"),
            format!("fastgate queue release --project {p}"),
        ),
    };
    Ok(Outcome::new()
        .text(text)
        .diagnostics(warnings)
        .field("hold", steered(&mark, None))
        .next(next))
}

pub fn release(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (_home, queue, warnings) = open()?;
    let mark = target(m)?;
    let was = queue.release(&mark)?;
    let name = match &mark {
        Mark::Run(r) => format!("run {r}"),
        Mark::Project(p) => format!("project {p}"),
    };
    let text = if was {
        format!("{name} is released\n")
    } else {
        format!("{name} was not held\n")
    };
    Ok(Outcome::new()
        .text(text)
        .diagnostics(warnings)
        .field("release", steered(&mark, Some(was)))
        .next("fastgate queue"))
}

fn steered(mark: &Mark, was_held: Option<bool>) -> Steered {
    let (run, project) = match mark {
        Mark::Run(r) => (Some(r.to_string()), None),
        Mark::Project(p) => (None, Some(p.clone())),
    };
    Steered {
        run,
        project,
        was_held,
    }
}

pub fn cancel(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (_home, queue, warnings) = open()?;
    let done = match target(m)? {
        Mark::Run(run) => vec![queue.cancel(&run)?],
        Mark::Project(p) => queue.cancel_project(&p)?,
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
        #[cfg(not(target_os = "linux"))]
        Reached::Requested => {
            format!("run {run}: cancellation requested, awaiting acknowledgement\n")
        }
        Reached::Ended => format!("run {run}'s command had already ended\n"),
    }
}
