//! Runs the commands that end a resource.
use super::{MAX, RECORD, digest, plan::Plan};
use crate::{
    process::quiet,
    session::resources::fault::{self, Output, ResourceFault},
};
use fastgate_base::fs::{claimed::Claimed, erase};
use fastgate_exec::process::capture::{ObservedExit, Retired, Session, WorkCheck};
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(60);

/// The stop plan as it was written when the resource started.
pub(super) fn sealed(parent: &Claimed, expected: &str) -> Result<Plan, String> {
    let bytes = parent
        .read_bounded(RECORD, MAX)?
        .ok_or("missing private stop plan")?;
    if digest(&bytes) != expected {
        return Err("resource stop plan changed".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid stop record".into())
}

/// Runs the pinned commands of `name`. A service that was killed for memory is given back all the
/// same, and the fault for those it served is the answer.
pub(super) fn execute(
    parent: &Claimed,
    (name, expected): (&str, &str),
    generation: Option<&Claimed>,
    grant: Option<&dyn super::ResourceGrant>,
    capture: &Session,
    check: WorkCheck<'_>,
) -> Result<Option<ResourceFault>, ResourceFault> {
    let plan = sealed(parent, expected)?;
    let mut last = ResourceFault::from("nothing is left that its commands could run in");
    for place in plan.places(parent, generation) {
        let copy = parent.claim_child(&format!("checkout-{}", fastgate_base::RunId::generate()))?;
        let ended = match plan.commands(place, parent, &copy, generation) {
            Ok(commands) => attempt(commands, (&plan, name), grant, &copy, capture, check)?,
            Err(why) => Ended::Badly(why.into()),
        };
        match ended {
            Ended::Well(killed) => return Ok(killed),
            Ended::Badly(why) => last = why,
        }
        let _ = erase::claimed(copy.path(), copy.identity());
    }
    Err(match plan.is_left_behind() {
        Some(project) => last.within(|why| left_behind(why, project, parent.path())),
        None => last,
    })
}

/// The only way out when the kept files are not enough and the project is gone.
fn left_behind(why: &str, project: &Path, folder: &Path) -> String {
    format!(
        "{why}. Its project {} was deleted. End it yourself, delete the folder {} and run \
         `fastgate resources gc` again",
        project.display(),
        folder.display()
    )
}

enum Ended {
    /// With the fault of a service that was killed for memory.
    Well(Option<ResourceFault>),
    Badly(ResourceFault),
}

/// Runs each of `commands` once. An error says that nobody knows what still runs, so nothing may
/// follow it.
fn attempt(
    commands: impl Iterator<Item = Result<Command, String>>,
    (plan, name): (&Plan, &str),
    grant: Option<&dyn super::ResourceGrant>,
    copy: &Claimed,
    capture: &Session,
    check: WorkCheck<'_>,
) -> Result<Ended, ResourceFault> {
    let until = plan.ends(Instant::now() + LIMIT);
    let (mut failed, mut said, mut killed) = (None, Vec::new(), None);
    for cmd in commands {
        let cmd = match cmd {
            Ok(cmd) => cmd,
            Err(why) => return Ok(Ended::Badly(ResourceFault::new(why, said))),
        };
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            return Ok(Ended::Badly("resource stop timed out".into()));
        };
        let (output, sink) = Output::within(copy.path())?;
        let mut over = |_| Instant::now() >= until;
        let out =
            quiet::command(|| capture.run_redirected_observed(&cmd, left, sink, check, &mut over));
        if out.retired != Retired::Proved {
            return Err(fault::unproved("stop did not prove retirement", out.exit).into());
        }
        if !matches!(out.exit, Ok(ObservedExit::Exited(Some(0)))) {
            failed.get_or_insert_with(|| match out.exit {
                Ok(ObservedExit::Exited(Some(code))) => {
                    format!("resource stop failed (exit {code})")
                }
                Ok(ObservedExit::Exited(None)) => "resource stop failed (no exit code)".to_owned(),
                Ok(ObservedExit::Stopped) => "resource stop failed (stopped)".to_owned(),
                Err(_) => "resource stop failed to run".to_owned(),
            });
            said.extend(output.last(&fault::secrets(&cmd)));
        } else if killed.is_none() && !output.is_empty() {
            killed = fault::kill(name, &cmd, output.last(&fault::secrets(&cmd)), grant).err();
        }
    }
    if let Some(failure) = failed {
        let why = format!("{failure}. Check ownership and retry with fastgate resources gc");
        return Ok(Ended::Badly(ResourceFault::new(why, said)));
    }
    Ok(Ended::Well(killed))
}
