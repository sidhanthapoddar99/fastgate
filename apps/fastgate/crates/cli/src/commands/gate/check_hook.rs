//! The project's own `gate-check`, run after the built-in check passes. A lane worker runs it under
//! the lease it holds; a caller outside the lease's scope runs it as that scope's command, through
//! [`payload`]. Both give it the same folder, variables, time limit and redacted log, prove that
//! its tree retired, and judge its end the same way.

use super::{plan::Mode, supervisor::fault};
use crate::frame::spec::{Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_process::process::{capture::Session, owned::WorkPhase};
use fastgate_queue::Lease;
use std::path::Path;
use std::process::Command;

mod log;
pub(super) mod payload;
mod verdict;

#[cfg(test)]
mod tests;

pub(super) const MODE_ENV: &str = "FASTGATE_GATE_MODE";
pub(super) const BASE_ENV: &str = "FASTGATE_GATE_BASE";
/// Tells a fastgate the hook starts to keep the hook's credentials out of what it prints.
const REDACT_ENV: &str = "_FASTGATE_REDACT_OUTPUT";

/// The declared hook and what it is told about the gate.
struct Hook<'a> {
    argv: &'a [String],
    loaded: &'a Loaded,
    mode: &'static str,
    base: &'a str,
}

impl<'a> Hook<'a> {
    /// The project's hook; `None` when it declares none.
    fn declared(
        loaded: &'a Loaded,
        mode: &Mode<'_>,
        base: Option<&'a str>,
    ) -> Result<Option<Self>, Failure> {
        let Some(hook) = &loaded.project.gate_check else {
            return Ok(None);
        };
        if hook.value.is_empty() {
            return Err(fault("gate-check has no program"));
        }
        Ok(Some(Self {
            argv: &hook.value,
            loaded,
            mode: mode.name(),
            base: base.unwrap_or_default(),
        }))
    }

    /// The project root as the folder, and the gate's mode, base and redaction in the variables,
    /// on the command that starts the hook or on the launcher that starts it.
    fn configure(&self, command: &mut Command) {
        command
            .current_dir(&self.loaded.root)
            .env(MODE_ENV, self.mode)
            .env(BASE_ENV, self.base)
            .env(REDACT_ENV, "1");
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.argv[0]);
        command.args(&self.argv[1..]);
        self.configure(&mut command);
        command
    }
}

/// Runs the hook from inside `lease`'s scope, as a lane worker that holds the lease does, with its
/// output in the log at `path`.
pub(super) fn run(
    outcome: Outcome,
    loaded: &Loaded,
    lease: &Lease,
    mode: &Mode<'_>,
    base: Option<&str>,
    path: &Path,
) -> Result<Outcome, Failure> {
    let Some(hook) = Hook::declared(loaded, mode, base)? else {
        return Ok(outcome);
    };
    lease.verify_capture_scope()?;
    let session = Session::in_lease_tree(|path| lease.register_scratch(path).map_err(|d| d.cause))
        .map_err(|_| fault("the gate-check supervisor could not start"))?;
    let check = lease.capture_check(true);
    let work_check = |phase, deadline, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        check(phase == WorkPhase::Preflight, deadline, allow)
    };
    let (capture, streams) = log::start(path, hook.argv)?;
    let (code, body) = session.run_redirected(
        &hook.command(),
        fastgate_config::DEFAULT_TIMEOUT,
        streams,
        &work_check,
    );
    let ran = verdict::Ran {
        log: path,
        body,
        ending: match code {
            Ok(code) => verdict::Ending::Exited(code),
            Err(error) => verdict::Ending::Unsettled(format!("{error:?}")),
        },
        capture: log::finish(capture),
    };
    Ok(verdict::judge(outcome, ran, &loaded.config))
}
