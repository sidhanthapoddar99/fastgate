use super::{plan::Mode, supervisor::fault};
use crate::frame::spec::{Exit, Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, codes};
use fastgate_process::process::{capture::Session, owned::WorkPhase};
use fastgate_queue::Lease;
use std::path::Path;
use std::process::Command;

mod log;

pub(super) const MODE_ENV: &str = "FASTGATE_GATE_MODE";
pub(super) const BASE_ENV: &str = "FASTGATE_GATE_BASE";

pub(super) fn run(
    outcome: Outcome,
    loaded: &Loaded,
    lease: &Lease,
    mode: &Mode<'_>,
    base: Option<&str>,
    path: &Path,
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
        .env(MODE_ENV, mode.name())
        .env(BASE_ENV, base.unwrap_or_default())
        .env("_FASTGATE_REDACT_OUTPUT", "1");

    lease.verify_capture_scope()?;
    let session = Session::in_lease_tree(|path| lease.register_scratch(path).map_err(|d| d.cause))
        .map_err(|_| fault("the gate-check supervisor could not start"))?;
    let check = lease.capture_check(true);
    let work_check = |phase, deadline, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        check(phase == WorkPhase::Preflight, deadline, allow)
    };
    let (capture, streams) = log::start(path, &hook.value)?;
    let code = session.run_redirected(
        &command,
        fastgate_config::DEFAULT_TIMEOUT,
        streams,
        &work_check,
    );
    let errors = crate::commands::queue::capture::finish_all(vec![capture]);
    let outcome = outcome.field("hook_log", path);
    if !errors.is_empty() || code.is_err() {
        let reason = match code {
            Err(error) => format!("{error:?}"),
            Ok(_) => errors[0].to_string(),
        };
        let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
        let diagnostic = Diagnostic::error(
            &codes::queue::COMMAND_NOT_RUN,
            "gate-check could not reach a settled result with complete output",
        )
        .note(redactor.apply(&reason));
        return Ok(outcome.diagnostic(with_excerpt(diagnostic, path)));
    }
    match code.expect("checked for a capture error") {
        Some(0) => Ok(outcome),
        Some(130) => {
            let diagnostic =
                Diagnostic::error(&codes::queue::CANCELLED, "gate-check was interrupted");
            Ok(outcome
                .exit(Exit::Interrupted)
                .diagnostic(with_excerpt(diagnostic, path)))
        }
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
            Ok(outcome.diagnostic(with_excerpt(diagnostic, path)))
        }
    }
}

fn with_excerpt(diagnostic: Diagnostic, path: &Path) -> Diagnostic {
    match log::excerpt(path) {
        Ok(summary) if !summary.is_empty() => diagnostic.note(summary),
        Ok(_) => diagnostic,
        Err(_) => diagnostic.note("the saved log excerpt could not be read"),
    }
}
