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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::frame::emit;
    use crate::runview::limits::tests::{valid, validator};
    use fastgate_queue::RunState;

    /// One of each way a cancel can reach a run. The match names every variant,
    /// so a new one fails to build here until it is listed and checked against the schema.
    fn every_reach() -> Vec<Reached> {
        let all = vec![
            Reached::Waiter,
            Reached::BeforeLaunch,
            Reached::Scope {
                name: "fastgate-r1.slice".into(),
            },
            Reached::Group { leader: 4242 },
            Reached::Job {
                name: "fastgate-r1".into(),
            },
            Reached::Session { leader: 4242 },
            Reached::Ended,
        ];
        for reached in &all {
            match reached {
                Reached::Waiter | Reached::BeforeLaunch | Reached::Ended => {}
                Reached::Scope { .. } | Reached::Group { .. } => {}
                Reached::Job { .. } | Reached::Session { .. } => {}
            }
        }
        all
    }

    /// Every way a cancel reaches a run, the job and session ones too, makes a document the
    /// committed schema takes, and a line of text.
    #[test]
    fn every_reach_of_a_cancel_fits_the_schema() {
        let schema = validator("queue-cancel.json");
        for (n, reached) in every_reach().into_iter().enumerate() {
            let done = vec![Cancelled {
                run: RunId::new(&format!("r{n}")).expect("a run ID"),
                state: RunState::Running,
                reached: reached.clone(),
            }];
            let outcome = Outcome::new().field("cancel", &done);
            let (_, fields, next) = outcome.parts();
            let doc: serde_json::Value =
                serde_json::from_str(&emit::document("queue cancel", 0, fields, &[], next))
                    .expect("the frame emits valid JSON");
            valid(&schema, &doc, &format!("{reached:?}"));
            assert!(
                line(&done[0]).starts_with(&format!("run r{n}")),
                "{reached:?}"
            );
        }
    }
}
