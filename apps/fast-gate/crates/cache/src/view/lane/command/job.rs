//! The admitted job owns the payload until verified retirement and settlement.

use super::{Certified, CommandRecording, CommandResult, Unkeyable};
use fast_gate_process::deadline::MonotonicDeadline;
use fast_gate_queue::{
    Ended, Launch,
    jobs::lifecycle::{AdmittedJob, Verdict},
    launch::Interrupt,
};
use std::time::{Duration, SystemTime};

impl CommandRecording<'_, '_> {
    pub fn run_job(
        mut self,
        mut job: AdmittedJob,
        input: &str,
        interrupt: &Interrupt,
        source_old_enough: bool,
        runtime: Duration,
        verify: impl FnOnce(&fast_gate_observe::Evidence) -> Result<(), Unkeyable>,
    ) -> fast_gate_diag::Result<CommandResult> {
        let grant = self.prepared.source.grant;
        let refusal = self.refusal.take().ok_or_else(|| {
            job_fault(std::io::Error::other(
                "the admitted job has no durable refusal",
            ))
        })?;
        let deadline = self.proof.until;
        if !job.matches_target(
            self.prepared.cache.project(),
            &self.prepared.checked.run.target,
        ) {
            return Err(job_fault(std::io::Error::other(
                "the admitted target changed",
            )));
        }
        let stdin = self.launch.take_stdin().map_err(job_fault)?;
        let stderr = self.launch.take_stderr();
        let stdout = self.launch.take_stdout();
        let started = grant.launch_job_before(
            &mut job,
            input,
            self.launch.argv(),
            |cmd| {
                cmd.stdin(stdin).stdout(stdout).stderr(stderr);
            },
            self.launch.cutoff(),
        )?;
        let Launch::Started(started) = started else {
            job.finish_unstarted("the protected job was cancelled".into())?;
            let _ = refusal.clear(deadline);
            return Ok(CommandResult {
                exit: 3,
                payload_status: None,
                wall_ms: 0,
                published: false,
                fallback: false,
                output: Vec::new(),
            });
        };
        let cutoff = MonotonicDeadline::after(runtime).unwrap_or(self.launch.cutoff());
        self.launch.cap_exec_sample(cutoff);
        let authorized = grant.authorize_launch(self.launch);
        let retired = job.retire_until(*started, interrupt, cutoff)?;
        let finished = retired.finished();
        let payload_status = match finished.ended {
            Ended::Exited(exit) => exit.code(),
            _ => None,
        };
        let output = self.output.take().map_or_else(Vec::new, |output| {
            output
                .finish(cutoff)
                .unwrap_or_else(|why| format!("{why}\n").into_bytes())
        });
        let (exit, mut verdict) =
            command_verdict(finished, authorized.is_ok(), interrupt.requested());
        let refused_setup = authorized.is_err()
            && !interrupt.requested()
            && finished.left == 0
            && payload_status.is_some();
        let wall_ms = finished.wall_ms;
        let candidate = authorized
            .ok()
            .filter(|_| matches!(exit, 0 | 1))
            .and_then(|authorized| {
                self.prepared
                    .certify(self.proof, authorized, finished, verify)
                    .ok()
            });
        let fallback = refused_setup || matches!(exit, 0 | 1) && candidate.is_none();
        if fallback {
            verdict = Verdict::Unjudged(
                "the sealed execution could not prove ordinary checkout semantics".into(),
            );
        }
        let (candidate, refusal) = match candidate {
            Some(Certified::Fail(failure)) => {
                // If the marker cannot be committed, the pre-exec refusal stays in place.
                let _ = refusal.refuse(failure, deadline);
                (None, None)
            }
            Some(Certified::Pass(candidate)) => (Some(candidate), Some(refusal)),
            None => (None, None),
        };
        let settled = retired.finish(verdict)?;
        let exit = match settled.result() {
            Some(Verdict::Pass) if exit == 0 => 0,
            Some(Verdict::Fail) if exit == 1 => 1,
            _ if exit == 130 => 130,
            _ => 3,
        };
        let published = match (exit, candidate, refusal) {
            (0, Some(candidate), Some(refusal)) => {
                refusal.clear(deadline).is_ok()
                    && source_old_enough
                    && self
                        .prepared
                        .cache
                        .publish(candidate, SystemTime::now())
                        .is_ok()
            }
            _ => false,
        };
        Ok(CommandResult {
            exit,
            payload_status,
            wall_ms,
            published,
            fallback,
            output,
        })
    }
}

fn command_verdict(
    finished: &fast_gate_queue::Finished,
    authorized: bool,
    cancelled: bool,
) -> (u8, Verdict) {
    if cancelled {
        return (
            130,
            Verdict::Unjudged("the protected command was interrupted".into()),
        );
    }
    if authorized
        && finished.left == 0
        && let Ended::Exited(status) = finished.ended
    {
        match status.code() {
            Some(0) => return (0, Verdict::Pass),
            Some(_) => return (1, Verdict::Fail),
            _ => {}
        }
    }
    (
        3,
        Verdict::Unjudged("the protected command did not retire with a complete verdict".into()),
    )
}

fn job_fault(_: std::io::Error) -> Box<fast_gate_diag::Diagnostic> {
    Box::new(fast_gate_diag::Diagnostic::error(
        &fast_gate_diag::codes::queue::COMMAND_NOT_RUN,
        "the protected job could not prepare its input",
    ))
}
