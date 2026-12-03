//! Resolve the output generation for a descendant of the exact queue-owned job.

use super::{Failure, Outcome, observe};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_process::sandbox::launch::writes::{self, QueryRole};
use fastgate_queue::jobs::output::{GenerationId, OutputRole};
use fastgate_queue::model::Registration;
use std::ffi::OsString;

pub(crate) const NAME: &str = "__output-view";
pub(crate) const VERIFY: &str = "__verify-output-view";

pub(crate) fn run(args: &[OsString]) -> Result<Outcome, Failure> {
    let (role, generation) = parse(args)?;
    let query = match role {
        OutputRole::Producer => QueryRole::Producer,
        OutputRole::Reader => QueryRole::Reader,
    };
    let exact = serde_json::to_string(&generation)
        .map_err(|_| refused("the output generation could not be encoded"))?;
    if let Some(root) =
        writes::output_query(query, &exact).map_err(|why| refused(&why.to_string()))?
    {
        return show(root.trim_end_matches('\n'));
    }
    resolve(role, &generation, None)
}

pub(crate) fn verify(args: &[OsString]) -> Result<Outcome, Failure> {
    let [role, generation, registration] = args else {
        return Err(refused(
            "the output verifier needs an exact job registration",
        ));
    };
    let registration = registration
        .to_str()
        .and_then(|value| serde_json::from_str::<Registration>(value).ok())
        .ok_or_else(|| refused("the output job registration is unreadable"))?;
    let (role, generation) = parse(&[role.clone(), generation.clone()])?;
    resolve(role, &generation, Some(&registration))
}

fn resolve(
    role: OutputRole,
    generation: &GenerationId,
    registration: Option<&Registration>,
) -> Result<Outcome, Failure> {
    let (queue, _, _) = observe()?;
    let lease = queue
        .as_ref()
        .map(fastgate_queue::Queue::enclosing)
        .transpose()?
        .flatten()
        .ok_or_else(|| refused("the output view requires a verified enclosing job"))?;
    if registration.is_some_and(|expected| *expected != lease.registration()) {
        return Err(refused(
            "the enclosing job does not match the output query registration",
        ));
    }
    let view = lease.verify_output_view(generation, role)?;
    show(view.root().to_str().unwrap_or(""))
}

fn show(root: &str) -> Result<Outcome, Failure> {
    if !root.starts_with('/') || root.contains(['\r', '\n']) {
        return Err(refused(
            "the verified output root cannot be printed as one path",
        ));
    }
    Ok(Outcome::new().text(root))
}

fn parse(args: &[OsString]) -> Result<(OutputRole, GenerationId), Failure> {
    let [role, generation] = args else {
        return Err(refused("the output view requires one role and generation"));
    };
    let role = match role.to_str() {
        Some("producer") => OutputRole::Producer,
        Some("reader") => OutputRole::Reader,
        _ => return Err(refused("the output role is not producer or reader")),
    };
    let generation = generation
        .to_str()
        .and_then(|value| serde_json::from_str(value).ok())
        .ok_or_else(|| refused("the output generation is unreadable"))?;
    Ok((role, generation))
}

fn refused(why: &str) -> Failure {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).into()
}
