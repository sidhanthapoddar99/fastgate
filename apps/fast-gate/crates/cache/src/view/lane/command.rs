//! Keep the recorded payload and the retirement receipt in one supervisor.

#[cfg(test)]
mod tests;

use super::paths::Checkout;
use super::{LaneSource, unavailable};
use crate::view::{Reads, RecipeKey};
use crate::{
    Cache, Candidate, Context, Input, Lookup, NativePolicy, Prepared, Unkeyable, key::feed,
};
use fast_gate_observe::{Recorder, RunIdentity, Trace, probe};
use fast_gate_process::{
    deadline::MonotonicDeadline,
    sandbox::launch::{Command, DeclaredFacts, MOUNTED_HELPER, Pending},
};
use fast_gate_queue::{
    Ended, Launch, Lease,
    jobs::lifecycle::{AdmittedJob, Verdict},
    launch::Interrupt,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Component, Path},
    process::Stdio,
    time::{Duration, Instant, SystemTime},
};

pub struct CommandRecipe<'a> {
    pub context: &'a Context<'a>,
    pub helper: &'a Path,
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub machine: Option<&'a DeclaredFacts>,
    pub native_policy: Option<NativePolicy>,
    pub checkout: Option<&'a Path>,
    /// Zero-based operands that the caller identified as paths. All other argv is literal.
    pub path_arguments: &'a [usize],
}

impl<'a> CommandRecipe<'a> {
    fn key_for(
        &self,
        logical: &Path,
        cache: &Cache,
    ) -> Result<(RecipeKey<'a>, Vec<OsString>), Unkeyable> {
        if self.path_arguments.iter().any(|&i| i >= self.args.len())
            || self.checkout.is_none() && !self.path_arguments.is_empty()
        {
            return Err(Unkeyable("the recipe has an invalid path operand".into()));
        }
        let mut key = RecipeKey::unchanged(self.context);
        let args = if let Some(checkout) = self.checkout {
            let checkout = Checkout::new(checkout, logical)?;
            key.environment = Some(checkout.environment(self.context.environment)?);
            self.args
                .iter()
                .enumerate()
                .map(|(index, arg)| {
                    if self.path_arguments.contains(&index) {
                        checkout.argument(arg)
                    } else {
                        Ok(arg.clone())
                    }
                })
                .collect::<Result<_, _>>()?
        } else {
            self.args.to_vec()
        };
        key.invocation = Some(self.identity(cache, &args)?);
        Ok((key, args))
    }

    fn identity(&self, cache: &Cache, args: &[OsString]) -> Result<[u8; 32], Unkeyable> {
        if self.program.as_os_str().is_empty()
            || fast_gate_observe::forbidden(self.program)
            || self
                .program
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            || !self.context.environment.keys().all(|key| {
                key.to_str()
                    .is_some_and(fast_gate_observe::valid_environment_name)
            })
        {
            return Err(Unkeyable(
                "the protected command recipe is unsupported".into(),
            ));
        }
        let mut hash = Sha256::new();
        feed(&mut hash, b"result store domain", cache.domain());
        if let Some(machine) = self.machine {
            feed(&mut hash, b"declared machine inputs", &machine.digest());
        }
        if let Some(policy) = self.native_policy {
            policy.key(&mut hash);
        }
        feed(
            &mut hash,
            b"program",
            self.program.as_os_str().as_encoded_bytes(),
        );
        for arg in args {
            feed(&mut hash, b"argument", arg.as_encoded_bytes());
        }
        Ok(hash.finalize().into())
    }
}

pub struct PreparedCommand<'a> {
    source: &'a LaneSource<'a>,
    cache: &'a Cache,
    checked: Prepared<'a>,
    recipe: &'a CommandRecipe<'a>,
    args: Vec<OsString>,
}

pub struct CommandRecording<'a, 'view> {
    prepared: &'a PreparedCommand<'view>,
    launch: Pending,
    proof: TraceProof,
    refusal: Option<crate::store::ResultAttempt>,
}

struct TraceProof {
    recorder: Recorder,
    trace: Trace,
    clock: Option<crate::store::LaunchClock>,
    until: Instant,
}

pub struct CommandResult {
    pub exit: u8,
    pub wall_ms: u64,
    pub published: bool,
    pub fallback: bool,
}

enum Certified {
    Pass(Candidate),
    Fail(crate::VerifiedFailure),
}

impl LaneSource<'_> {
    pub fn prepare_command<'a>(
        &'a self,
        run: &'a RunIdentity,
        recipe: &'a CommandRecipe<'a>,
        inputs: &BTreeSet<Input>,
        cache: &'a Cache,
        now: SystemTime,
    ) -> Result<PreparedCommand<'a>, Unkeyable> {
        self.prepare_with(run, recipe, Reads::Explicit(inputs), cache, now)
    }

    /// Use a candidate read set from this cache. The strong key still requires every current
    /// declared input, the complete view, and a fresh snapshot of all proposed paths.
    pub fn prepare_previous_command<'a>(
        &'a self,
        run: &'a RunIdentity,
        recipe: &'a CommandRecipe<'a>,
        required: &BTreeSet<Input>,
        cache: &'a Cache,
        now: SystemTime,
    ) -> Result<PreparedCommand<'a>, Unkeyable> {
        self.prepare_with(run, recipe, Reads::Previous(required, cache), cache, now)
    }

    fn prepare_with<'a>(
        &'a self,
        run: &'a RunIdentity,
        recipe: &'a CommandRecipe<'a>,
        reads: Reads<'_>,
        cache: &'a Cache,
        now: SystemTime,
    ) -> Result<PreparedCommand<'a>, Unkeyable> {
        if self.grant.generation().lane().project() != cache.project() {
            return Err(Unkeyable(
                "the source grant belongs to another cache project".into(),
            ));
        }
        let (key, args) = recipe.key_for(&self.logical, cache)?;
        let checked = Prepared::prepare(self, run, key, reads, cache.keys(), (now, self.deadline))?;
        Ok(PreparedCommand {
            source: self,
            cache,
            checked,
            recipe,
            args,
        })
    }
}

impl PreparedCommand<'_> {
    pub fn lookup(&self, now: SystemTime, reuse: bool) -> Result<Lookup, Unkeyable> {
        if !reuse {
            return Ok(Lookup::Miss("reuse was bypassed by request"));
        }
        let (_, machine) = match self.native_policy() {
            Ok(bound) => bound,
            Err(reason) => return Ok(Lookup::Miss(reason)),
        };
        let found = self.checked.lookup(self.cache, now, true)?;
        if matches!(found, Lookup::Hit(_)) {
            let machine = machine.clone();
            probe::within(self.source.deadline, move || machine.recheck())
                .and_then(|result| result)
                .map_err(|_| {
                    Unkeyable("the declared native machine facts could not be rechecked".into())
                })?;
        }
        Ok(found)
    }

    /// The last decision before committing to skip. Check the live caller's recipe
    /// and inputs before sampling the clock under the failure marker's lock.
    pub fn authorize_hit(
        &self,
        now: SystemTime,
        live: impl FnOnce() -> Result<(), Unkeyable> + Send + 'static,
    ) -> Result<Lookup, Unkeyable> {
        let pass = match self.lookup(now, true)? {
            Lookup::Hit(pass) => pass,
            miss => return Ok(miss),
        };
        let (policy, _) = self.native_policy().map_err(|why| Unkeyable(why.into()))?;
        self.cache.authorize_before(
            (self.checked.before.key(), Some(self.family())),
            pass,
            policy,
            self.source.deadline,
            live,
        )
    }

    fn family(&self) -> String {
        let mut hash = Sha256::new();
        feed(
            &mut hash,
            b"execution family",
            self.checked.selector.hex().as_bytes(),
        );
        feed(
            &mut hash,
            b"source manifest",
            &self.checked.view().stamp.manifest,
        );
        format!("attempt-{}", crate::Key(hash.finalize().into()).hex())
    }

    pub fn record_hit(&self, pass: &crate::Pass) -> Result<(), Unkeyable> {
        self.cache.record_hit(self.checked.run, pass)
    }

    fn native_policy(&self) -> Result<(NativePolicy, &DeclaredFacts), &'static str> {
        match (self.recipe.native_policy, self.recipe.machine) {
            (Some(policy), Some(machine)) => Ok((policy, machine)),
            _ => Err("the native launch has unbound ambient machine inputs"),
        }
    }

    /// A whole command without a report passes on a clean exit and a complete live trace.
    /// The caller cannot attach a trace, verdict or completion from another execution.
    pub fn execute(self, lease: &mut Lease, deadline: Instant) -> Result<Candidate, Unkeyable> {
        if lease.registration() != *self.source.grant.registration() {
            return Err(Unkeyable(
                "the prepared command belongs to another queue lease".into(),
            ));
        }
        let who = &lease.record().ticket.who;
        let target = who
            .target
            .strip_prefix("run:target:")
            .unwrap_or(&who.target);
        if target != self.checked.run.target {
            return Err(Unkeyable(
                "the prepared command names another queue target".into(),
            ));
        }
        if who.project != self.cache.project().as_str() {
            return Err(Unkeyable(
                "the queue lease belongs to another cache project".into(),
            ));
        }
        let mut recording = self.begin(deadline)?;
        let started = start(self.source.grant, lease, &mut recording.launch)?;
        let cutoff = recording.launch.cutoff();
        let authorized = self.source.grant.authorize_launch(recording.launch);
        let finished = started
            .wait_until(cutoff)
            .map_err(|_| Unkeyable("the protected command could not retire".into()))?;
        let authorized = authorized.map_err(unavailable)?;
        match self.certify(recording.proof, authorized, &finished, |_| Ok(()))? {
            Certified::Pass(candidate) => Ok(candidate),
            Certified::Fail(failure) => {
                self.cache.record_failure(failure)?;
                Err(Unkeyable("the protected command failed".into()))
            }
        }
    }

    pub fn begin(&self, deadline: Instant) -> Result<CommandRecording<'_, '_>, Unkeyable> {
        let deadline = deadline.min(self.source.deadline);
        let cutoff = MonotonicDeadline::from_instant(deadline)
            .ok_or_else(|| Unkeyable("the protected deadline is out of range".into()))?;
        let program = self.source.logical.join(self.recipe.program);
        let mut recorder =
            Recorder::new(self.source.observation_policy(), self.checked.run.clone());
        recorder.protected_payload(MOUNTED_HELPER.into(), program.clone());
        recorder.environment(
            self.checked
                .recipe
                .context()
                .environment
                .keys()
                .filter_map(|key| key.to_str().map(str::to_owned)),
        );
        let trace = recorder
            .begin(Some(deadline))
            .map_err(unavailable)?
            .ok_or_else(|| Unkeyable("a live tracer could not start".into()))?;
        let launch = self.launch(&program, &trace, deadline, cutoff)?;
        let clock = self
            .native_policy()
            .ok()
            .map(|(policy, _)| policy.read_at_launch())
            .transpose()?;
        Ok(CommandRecording {
            prepared: self,
            launch,
            refusal: None,
            proof: TraceProof {
                recorder,
                trace,
                clock,
                until: deadline,
            },
        })
    }

    pub fn begin_job(&self, deadline: Instant) -> Result<CommandRecording<'_, '_>, Unkeyable> {
        let mut recording = self.begin(deadline)?;
        recording.refusal = Some(
            self.cache
                .reserve_attempt(self.family(), recording.proof.until)?,
        );
        Ok(recording)
    }

    fn certify(
        &self,
        proof: TraceProof,
        authorized: fast_gate_queue::lanes::SourceExecution<'_>,
        finished: &fast_gate_queue::Finished,
        verify: impl FnOnce(&fast_gate_observe::Evidence) -> Result<(), Unkeyable>,
    ) -> Result<Certified, Unkeyable> {
        let TraceProof {
            mut recorder,
            trace,
            clock,
            until: deadline,
        } = proof;
        if !authorized.matches_context(
            &self.recipe.context.fast_gate_binary,
            self.checked.recipe.context().environment,
        ) {
            return Err(Unkeyable(
                "the protected command used a different recipe".into(),
            ));
        }
        let Ended::Exited(status) = finished.ended else {
            return Err(Unkeyable(
                "the protected command did not exit normally".into(),
            ));
        };
        recorder.ended_before(trace, status.code(), finished.left != 0, deadline);
        if finished.left != 0 || status.code().is_none() {
            return Err(Unkeyable(
                "the protected command did not pass in full".into(),
            ));
        }
        let evidence = recorder.finish_before(deadline);
        verify(&evidence)?;
        let candidate = self.checked.stage(
            &evidence,
            authorized.entered().directory_projection(),
            finished.wall_ms,
            SystemTime::now(),
            deadline,
            status.success(),
        )?;
        let clock = clock.ok_or_else(|| {
            Unkeyable("the native launch has unbound ambient machine inputs".into())
        })?;
        let candidate = candidate.with_clock(clock).bind(self.cache);
        if !status.success() {
            return Ok(Certified::Fail(candidate.into_failure()));
        }
        Ok(Certified::Pass(candidate))
    }

    fn launch(
        &self,
        program: &Path,
        trace: &fast_gate_observe::Trace,
        deadline: Instant,
        cutoff: MonotonicDeadline,
    ) -> Result<Pending, Unkeyable> {
        let mount = self
            .source
            .grant
            .mount_request_before(self.source.shm, deadline)
            .map_err(unavailable)?;
        let (writer, tracer) = trace.inherited_output();
        Pending::new(
            &Command {
                helper: self.recipe.helper,
                helper_digest: self.recipe.context.fast_gate_binary,
                provider: mount.provider(),
                logical_root: mount.logical_root(),
                private_shm_bytes: mount.private_shm_bytes(),
                program,
                args: &self.args,
                environment: self.checked.recipe.context().environment,
                machine: self.recipe.machine,
                trace_output: Some(writer),
            },
            &tracer,
            cutoff,
        )
        .map_err(unavailable)
    }
}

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
        let started = grant.launch_job_before(
            &mut job,
            input,
            self.launch.argv(),
            |cmd| {
                cmd.stdin(stdin).stdout(Stdio::null()).stderr(stderr);
            },
            self.launch.cutoff(),
        )?;
        let Launch::Started(started) = started else {
            job.finish_unstarted("the protected job was cancelled".into())?;
            let _ = refusal.clear(deadline);
            return Ok(CommandResult {
                exit: 3,
                wall_ms: 0,
                published: false,
                fallback: false,
            });
        };
        let cutoff = MonotonicDeadline::after(runtime).unwrap_or(self.launch.cutoff());
        let authorized = grant.authorize_launch(self.launch);
        let retired = job.retire_until(*started, interrupt, cutoff)?;
        let finished = retired.finished();
        let (exit, mut verdict) =
            command_verdict(finished, authorized.is_ok(), interrupt.requested());
        let wall_ms = finished.wall_ms;
        let candidate = authorized
            .ok()
            .filter(|_| matches!(exit, 0 | 1))
            .and_then(|authorized| {
                self.prepared
                    .certify(self.proof, authorized, finished, verify)
                    .ok()
            });
        let fallback = matches!(exit, 0 | 1) && candidate.is_none();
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
            wall_ms,
            published,
            fallback,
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

fn start(
    grant: &fast_gate_queue::lanes::SourceGrant<'_>,
    lease: &mut Lease,
    launch: &mut Pending,
) -> Result<Box<fast_gate_queue::launch::Started>, Unkeyable> {
    let stdin = launch.take_stdin().map_err(unavailable)?;
    let stderr = launch.take_stderr();
    match grant.launch_before(
        lease,
        launch.argv(),
        |cmd| {
            cmd.stdin(stdin).stdout(Stdio::null()).stderr(stderr);
        },
        launch.cutoff(),
    ) {
        Ok(Launch::Started(started)) => Ok(started),
        _ => Err(Unkeyable(
            "the queue did not start the protected command".into(),
        )),
    }
}
