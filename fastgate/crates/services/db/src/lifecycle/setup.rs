//! Bind a project command to a copy or to each of its schemas in turn.
use super::{Bound, Lease, RunFile, Urls, bound_for, hook_error, run_hook};
use crate::spec::{Expansion, Hook};
use fastgate_base::hook_args::HookArgs;
use std::sync::atomic::AtomicBool;

pub(super) fn invoke(
    run: &RunFile,
    urls: &Urls,
    bound: &Bound,
    lease: &mut Lease,
    hook: &Hook,
    phase: &str,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<()> {
    if hook.expand == Expansion::Literal {
        return run_hook(run, urls, bound, lease, &hook.command, phase, stop);
    }
    let invoke_one = |current: &Urls, vars: &Bound, lease: &mut Lease| {
        let args =
            arguments(current, lease, hook).map_err(|why| hook_error(phase, current, vec![why]))?;
        run_hook(run, current, vars, lease, &args, phase, stop)
    };
    invoke_one(urls, bound, lease)?;
    if hook.expand == Expansion::Schema && urls.schemas.len() > 1 {
        let mut current = urls.clone();
        for i in 1..urls.schemas.len() {
            current.schemas.swap(0, i);
            let vars = bound_for(run, &current, lease)?;
            invoke_one(&current, &vars, lease)?;
            current.schemas.swap(0, i);
        }
    }
    Ok(())
}

fn arguments(urls: &Urls, lease: &Lease, hook: &Hook) -> Result<Vec<String>, String> {
    // run_hook checks liveness for setup. Recovery can encounter a lease predating birth records.
    HookArgs {
        schema: urls.schemas.first().ok_or("no schema to bind")?,
        database: &urls.database,
        owner_pid: &lease.owner_pid.to_string(),
        owner_birth: lease.owner_birth.as_deref().unwrap_or_default(),
    }
    .expand(&hook.command)
}
