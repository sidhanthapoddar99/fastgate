use super::{plan::Mode, supervisor::fault};
use crate::frame::spec::{Exit, Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, codes};
use fastgate_process::process::{capture::Session, owned::WorkPhase};
use fastgate_queue::Lease;
use std::process::Command;

pub(super) fn run(
    outcome: Outcome,
    loaded: &Loaded,
    lease: &Lease,
    mode: &Mode<'_>,
    base: Option<&str>,
) -> Result<Outcome, Failure> {
    let Some(hook) = &loaded.project.gate_check else {
        return Ok(outcome);
    };
    let Some((program, args)) = hook.value.split_first() else {
        return Err(fault("gate-check has no program"));
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(&loaded.root)
        .env("FASTGATE_GATE_MODE", mode.name())
        .env("FASTGATE_GATE_BASE", base.unwrap_or_default());

    lease.verify_capture_scope()?;
    let session = Session::in_lease_tree(|path| lease.register_scratch(path).map_err(|d| d.cause))
        .map_err(|_| fault("the gate-check supervisor could not start"))?;
    let check = lease.capture_check(true);
    let work_check = |phase, deadline, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        check(phase == WorkPhase::Preflight, deadline, allow)
    };
    let output = session
        .run_checked(
            &command,
            false,
            Vec::new(),
            fastgate_config::DEFAULT_TIMEOUT,
            256 * 1024,
            Some(&work_check),
        )
        .map_err(|_| fault("gate-check could not start or reach a settled result"))?;
    match output.code {
        Some(0) => Ok(outcome),
        Some(130) => Ok(outcome.exit(Exit::Interrupted)),
        code => {
            let diagnostic = match code {
                Some(code) if code != 3 => Diagnostic::error(
                    &codes::queue::COMMAND_FAILED,
                    format!("gate-check exited {code}"),
                ),
                _ => Diagnostic::error(
                    &codes::queue::COMMAND_NOT_RUN,
                    "gate-check could not run to a verdict",
                ),
            };
            let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
            let summary: String = redactor.apply(&output.stderr).chars().take(4000).collect();
            let diagnostic = if summary.is_empty() {
                diagnostic
            } else {
                diagnostic.note(summary)
            };
            Ok(outcome.diagnostic(diagnostic))
        }
    }
}
