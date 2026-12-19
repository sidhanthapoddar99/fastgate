//! Bind a project command to a copy or to each of its schemas in turn.
use super::{Bound, Lease, RunFile, Urls, bound_for, hook_error, run_hook};
use crate::spec::{Expansion, Hook};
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
    let Some(birth) = lease.owner_birth.clone() else {
        return Err(hook_error(
            phase,
            urls,
            vec!["unknown borrower start time".into()],
        ));
    };
    let count = if hook.expand == Expansion::Schema {
        urls.schemas.len()
    } else {
        1
    };
    if urls.schemas.is_empty() {
        return Err(hook_error(phase, urls, vec!["no schema to bind".into()]));
    }
    let pid = lease.owner_pid.to_string();
    for i in 0..count {
        let mut current = urls.clone();
        current.schemas.swap(0, i);
        let vars = bound_for(run, &current, lease)?;
        let args = hook
            .command
            .iter()
            .map(|word| {
                word.replace("{schema}", &current.schemas[0])
                    .replace("{database}", &current.database)
                    .replace("{owner-pid}", &pid)
                    .replace("{owner-birth}", &birth)
            })
            .collect::<Vec<_>>();
        run_hook(run, &current, &vars, lease, &args, phase, stop)?;
    }
    Ok(())
}
