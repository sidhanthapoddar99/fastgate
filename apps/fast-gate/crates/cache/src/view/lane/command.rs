//! Keep the recorded payload and the retirement receipt in one supervisor.

#[cfg(test)]
mod tests;

mod job;

use super::paths::Checkout;
use super::{LaneSource, unavailable};
use crate::view::{Reads, RecipeKey};
use crate::{
    Cache, Candidate, Context, Input, Lookup, NativePolicy, Prepared, Snapshot, Unkeyable,
    key::feed,
};
use fast_gate_observe::{Recorder, RunIdentity, Trace};
use fast_gate_process::{
    deadline::MonotonicDeadline,
    process::capture::OutputPipes,
    sandbox::launch::{
        Command, DeclaredFacts, MOUNTED_HELPER, MountPolicy, OrdinaryExecutable, Pending,
    },
};
use fast_gate_queue::{Ended, Launch, Lease};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::{Instant, SystemTime},
};

pub struct CommandRecipe<'a> {
    pub context: &'a Context<'a>,
    pub helper: &'a Path,
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub machine: Option<&'a DeclaredFacts>,
    pub native_policy: Option<NativePolicy>,
    pub mount_policy: Option<MountPolicy>,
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
        if let Some(mount) = self.mount_policy {
            feed(
                &mut hash,
                b"checkout mount restrictions",
                &mount.key_flags(),
            );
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
    output: Option<OutputPipes>,
}

struct TraceProof {
    recorder: Recorder,
    trace: Trace,
    clock: Option<crate::store::LaunchClock>,
    until: Instant,
}

pub struct CommandResult {
    pub exit: u8,
    pub payload_status: Option<i32>,
    pub wall_ms: u64,
    pub published: bool,
    pub fallback: bool,
    pub output: Vec<u8>,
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
        if let Err(reason) = self.native_policy() {
            return Ok(Lookup::Miss(reason));
        }
        self.checked.lookup(self.cache, now, true)
    }

    /// The last decision before committing to skip. Check the live caller's recipe
    /// and inputs before sampling the clock under the failure marker's lock.
    pub fn authorize_hit<T: Eq>(
        &self,
        now: SystemTime,
        mut live: impl FnMut(&[PathBuf]) -> Result<T, Unkeyable> + Send + 'static,
    ) -> Result<Lookup, Unkeyable> {
        let pass = match self.lookup(now, true)? {
            Lookup::Hit(pass) => pass,
            miss => return Ok(miss),
        };
        let (policy, machine) = self.native_policy().map_err(|why| Unkeyable(why.into()))?;
        let machine = machine.clone();
        let affinity = self.checked.before.affinity_revision();
        let absent = self.checked.before.missing_paths();
        let owner = rustix::thread::gettid();
        self.cache.authorize_before(
            (self.checked.before.key(), Some(self.family())),
            pass,
            policy,
            self.source.deadline,
            move || {
                machine.recheck_for(owner).map_err(|_| {
                    Unkeyable("the declared native machine facts could not be rechecked".into())
                })?;
                let state = live(&absent)?;
                Snapshot::recheck_affinity(affinity, owner)?;
                Ok(state)
            },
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
        self.begin_with_output(deadline, None)
    }

    fn begin_with_output(
        &self,
        deadline: Instant,
        output: Option<(usize, &OrdinaryExecutable)>,
    ) -> Result<CommandRecording<'_, '_>, Unkeyable> {
        let deadline = deadline.min(self.source.deadline);
        let cutoff = MonotonicDeadline::from_instant(deadline)
            .ok_or_else(|| Unkeyable("the protected deadline is out of range".into()))?;
        let program = self.source.logical.join(self.recipe.program);
        let mut recorder =
            Recorder::new(self.source.observation_policy(), self.checked.run.clone());
        let spelling = if output.is_some() {
            Path::new(".").join(self.recipe.program)
        } else {
            program.clone()
        };
        recorder.protected_payload(MOUNTED_HELPER.into(), spelling);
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
        let (launch, output) = self.launch(&program, &trace, deadline, cutoff, output)?;
        let clock = self
            .native_policy()
            .ok()
            .map(|(policy, _)| policy.read_at_launch())
            .transpose()?;
        Ok(CommandRecording {
            prepared: self,
            launch,
            refusal: None,
            output,
            proof: TraceProof {
                recorder,
                trace,
                clock,
                until: deadline,
            },
        })
    }

    pub fn begin_job(
        &self,
        deadline: Instant,
        output_limit: usize,
        executable: &OrdinaryExecutable,
    ) -> Result<CommandRecording<'_, '_>, Unkeyable> {
        if self.recipe.mount_policy != Some(executable.policy()) {
            return Err(Unkeyable(
                "the ordinary executable mount restrictions changed".into(),
            ));
        }
        let mut recording = self.begin_with_output(deadline, Some((output_limit, executable)))?;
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
        output: Option<(usize, &OrdinaryExecutable)>,
    ) -> Result<(Pending, Option<OutputPipes>), Unkeyable> {
        let mount = self
            .source
            .grant
            .mount_request_before(self.source.shm, deadline)
            .map_err(unavailable)?;
        let (writer, tracer) = trace.inherited_output(output.is_some());
        let command = Command {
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
        };
        match output {
            Some((bytes, executable)) => {
                Pending::with_output(&command, &tracer, cutoff, bytes, executable)
                    .map(|(pending, capture)| (pending, Some(capture)))
            }
            None => Pending::new(&command, &tracer, cutoff).map(|pending| (pending, None)),
        }
        .map_err(unavailable)
    }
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
