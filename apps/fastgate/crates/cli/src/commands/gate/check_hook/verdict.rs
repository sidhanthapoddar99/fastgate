//! How a finished gate-check becomes the check rung's result, whichever way it ran: the same log
//! fields, the same findings with the log's excerpt, and the same exits.

use super::log;
use crate::frame::spec::{Exit, Outcome};
use fastgate_config::Config;
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::Path;
use std::time::Duration;

/// How the hook's run ended.
#[derive(Debug)]
pub(super) enum Ending {
    /// It ran to its end: its exit code, or `None` when a signal ended it.
    Exited(Option<i32>),
    /// It reached no settled result with complete output: why.
    Unsettled(String),
    /// The gate's foreground interrupt stopped it; why its retirement was not proved, when it was
    /// not.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only the scope payload sees the gate's interrupt")
    )]
    Interrupted(Option<String>),
}

/// One run of the hook.
pub(super) struct Ran<'a> {
    pub(super) log: &'a Path,
    /// From the hook's spawn to its observed exit, when both were witnessed.
    pub(super) body: Option<Duration>,
    pub(super) ending: Ending,
    /// What went wrong while its output was written to the log.
    pub(super) capture: Vec<std::io::Error>,
}

/// The rung's outcome after the hook: `outcome` with the log's path and the hook's time, and the
/// finding its end earns. A credential the config names never reaches a finding's reason.
pub(super) fn judge(outcome: Outcome, ran: Ran<'_>, config: &Config) -> Outcome {
    let outcome = outcome
        .field("hook_log", ran.log)
        .field("hook_body_ms", ran.body.map(millis));
    let redact = |why: &str| fastgate_run::session::run_redactor(config, None).apply(why);
    let capture = ran.capture.first().map(ToString::to_string);
    let diagnostic = match ran.ending {
        Ending::Interrupted(unproved) => {
            let notes = unproved.iter().chain(&capture).map(|why| redact(why));
            return interrupted(outcome, ran.log, notes);
        }
        Ending::Unsettled(why) => unsettled(&redact(&why)),
        _ if capture.is_some() => unsettled(&redact(capture.as_deref().unwrap_or_default())),
        Ending::Exited(Some(0)) => return outcome,
        Ending::Exited(Some(130)) => return interrupted(outcome, ran.log, None),
        Ending::Exited(Some(code)) if code != 3 => {
            Diagnostic::error(&code::COMMAND_FAILED, format!("gate-check exited {code}"))
        }
        Ending::Exited(_) => Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            "gate-check could not run to a verdict",
        ),
    };
    outcome.diagnostic(with_excerpt(diagnostic, ran.log))
}

fn unsettled(why: &str) -> Diagnostic {
    Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        "gate-check could not reach a settled result with complete output",
    )
    .note(why)
}

fn interrupted(outcome: Outcome, log: &Path, notes: impl IntoIterator<Item = String>) -> Outcome {
    let diagnostic = notes.into_iter().fold(
        Diagnostic::error(&code::CANCELLED, "gate-check was interrupted"),
        Diagnostic::note,
    );
    outcome
        .exit(Exit::Interrupted)
        .diagnostic(with_excerpt(diagnostic, log))
}

fn with_excerpt(diagnostic: Diagnostic, path: &Path) -> Diagnostic {
    match log::excerpt(path) {
        Ok(summary) if !summary.is_empty() => diagnostic.note(summary),
        Ok(_) => diagnostic,
        Err(_) => diagnostic.note("the saved log excerpt could not be read"),
    }
}

fn millis(time: Duration) -> u64 {
    time.as_millis().try_into().unwrap_or(u64::MAX)
}
