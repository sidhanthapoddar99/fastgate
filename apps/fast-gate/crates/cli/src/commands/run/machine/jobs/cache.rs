//! Reuse a whole command under the same job and protected source grant as its traced miss.

mod lane;
mod recipe_revision;
mod report;
mod source;

use super::{Driver, Failure, LeafOutcome, TargetJob, Work};
use crate::runview::cache::Decision;
use fast_gate_cache::{Cache, CommandRecipe, Context, LaneSource, Lookup, NativePolicy, Unkeyable};
use fast_gate_config::RunKind;
use fast_gate_observe::RunIdentity;
use fast_gate_process::sandbox::launch::{DeclaredFacts, OrdinaryExecutable};
use fast_gate_queue::jobs::lifecycle::AdmittedJob;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    num::NonZeroU64,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

pub(super) enum Attempt {
    Ordinary,
    RetryOrdinary,
    Report(Box<LeafOutcome>),
}

pub(super) fn attempt(
    driver: &Driver<'_, '_>,
    work: &Work<'_>,
    plan: &TargetJob,
    input: &str,
    deadline: Instant,
    admitted: &mut Option<AdmittedJob>,
) -> Result<Attempt, Failure> {
    let Some(run) = Eligible::check(work, &plan.target) else {
        return Ok(Attempt::Ordinary);
    };
    if !driver.queue.scopes {
        return Ok(Attempt::Ordinary);
    }
    let job = admitted
        .as_ref()
        .expect("the coordinator owns its admitted job");
    let Ok(preparation) = Prepared::new(driver, work, &run, job, deadline) else {
        return Ok(Attempt::Ordinary);
    };
    if !same_recipe(driver, work) {
        let _ = preparation.lane.retire();
        return Ok(Attempt::Ordinary);
    }
    let result = preparation.run(driver, work, &run, input, (deadline, admitted));
    let retired = preparation.lane.retire();
    let Some(result) = result? else {
        return Ok(Attempt::Ordinary);
    };
    if result.fallback {
        retired.map_err(|_| super::fault("the discarded source view could not retire"))?;
        return Ok(Attempt::RetryOrdinary);
    }
    report::deliver(driver, work, plan, result, retired.err())
        .map(Box::new)
        .map(Attempt::Report)
}

fn same_recipe(driver: &Driver<'_, '_>, work: &Work<'_>) -> bool {
    work.matches
        .and_then(|matches| crate::selection::load(matches).ok())
        .is_some_and(|fresh| super::Recipe::new(&fresh, &driver.queue.limits) == driver.recipe)
}

struct Eligible<'a> {
    program: &'a Path,
    argv: Vec<OsString>,
    policy: NativePolicy,
    env: BTreeMap<OsString, OsString>,
    settings: Vec<u8>,
    timeout: Duration,
}

impl<'a> Eligible<'a> {
    fn check(work: &'a Work<'_>, target: &str) -> Option<Self> {
        let loaded = work.loaded;
        let config = &loaded.config;
        if !work.result_reuse || !config.deterministic_apart_from_traced_inputs {
            return None;
        }
        let policy =
            NativePolicy::deterministic_apart_from_traced_inputs(config.result_cache_clock_ttl?)?;
        let run = config.runs.get(target)?;
        let RunKind::Command { argv, junit: false, .. } = &run.kind else {
            return None;
        };
        let (program, rest) = argv.split_first()?;
        let program = Path::new(program.strip_prefix("./")?);
        let env =
            fast_gate_run::session::CommandEnvironment::for_target(config, target, &loaded.root)?
                .stable()?;
        let env = env
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        Some(Self {
            program,
            argv: rest.iter().map(OsString::from).collect(),
            policy,
            env,
            settings: format!("{run:?}").into_bytes(),
            timeout: run.timeout,
        })
    }
}

type LiveRevisions = ([u8; 32], [u8; 32]);

struct Prepared {
    lane: lane::Lane,
    cache: Cache,
    files: std::sync::Arc<source::Files>,
    executable: std::sync::Arc<OrdinaryExecutable>,
    helper: PathBuf,
    helper_digest: [u8; 32],
    machine: DeclaredFacts,
    run: RunIdentity,
}

impl Prepared {
    fn new(
        driver: &Driver<'_, '_>,
        work: &Work<'_>,
        run: &Eligible<'_>,
        job: &AdmittedJob,
        deadline: Instant,
    ) -> Result<Self, Unkeyable> {
        let grant = job.grant();
        let funded = NonZeroU64::new(grant.grant.memory / 8)
            .ok_or_else(|| Unkeyable("no memory for the protected source".into()))?;
        let files = std::sync::Arc::new(source::Files::read(
            &work.loaded.root,
            funded.get(),
            deadline,
        )?);
        files.inputs(run.program)?;
        let helper = std::env::current_exe().map_err(|_| unavailable())?;
        let env = run.env.clone();
        let memory = grant.grant.memory;
        let owner = rustix::thread::gettid();
        let source = std::sync::Arc::clone(&files);
        let program = run.program.to_owned();
        let (helper_digest, machine, executable) =
            fast_gate_observe::probe::within(deadline, move || {
                let executable = source.executable(&program)?;
                let helper =
                    Sha256::digest(std::fs::read("/proc/self/exe").map_err(|_| unavailable())?)
                        .into();
                let machine = DeclaredFacts::capture_for("fast-gate", &env, Some(memory), owner)
                    .map_err(|_| unavailable())?;
                Ok::<_, Unkeyable>((helper, machine, executable))
            })
            .map_err(|_| unavailable())??;
        let cache = Cache::open(driver.home, work.project)?;
        let lane = lane::Lane::prepare(
            driver.home,
            work.project,
            &grant.registration,
            &files,
            funded,
            deadline,
        )?;
        Ok(Self {
            lane,
            cache,
            files,
            executable: std::sync::Arc::new(executable),
            helper,
            helper_digest,
            machine,
            run: RunIdentity {
                run_id: work.run_id.to_owned(),
                target: work.picked.targets[0].clone(),
                lane: "whole".into(),
            },
        })
    }

    fn run(
        &self,
        driver: &Driver<'_, '_>,
        work: &Work<'_>,
        command: &Eligible<'_>,
        input: &str,
        job: (Instant, &mut Option<AdmittedJob>),
    ) -> Result<Option<report::Result>, Failure> {
        let (deadline, admitted) = job;
        let context = Context {
            unit: &self.run.target,
            lane: &self.run.lane,
            config: &command.settings,
            fast_gate_binary: self.helper_digest,
            toolchain: &BTreeMap::new(),
            derived: &BTreeMap::new(),
            environment: &command.env,
        };
        let recipe = CommandRecipe {
            context: &context,
            helper: &self.helper,
            program: command.program,
            args: &command.argv,
            machine: Some(&self.machine),
            native_policy: Some(command.policy),
            mount_policy: Some(self.executable.policy()),
            checkout: None,
            path_arguments: &[],
        };
        let Ok(grant) = self.lane.claim(deadline) else {
            return Ok(None);
        };
        let Ok(mount) = grant.mount_request_before(lane::SHM, deadline) else {
            return Ok(None);
        };
        let provider = mount.provider().to_owned();
        let files = self.files.clone();
        if !matches!(
            fast_gate_observe::probe::within(deadline, move || files
                .verify_modes(&provider, deadline)),
            Ok(Ok(()))
        ) {
            return Ok(None);
        }
        if !lane::static_executable(&grant, command.program, deadline) {
            return Ok(None);
        }
        let Ok(source) = LaneSource::from_grant(&grant, lane::SHM, deadline) else {
            return Ok(None);
        };
        let inputs = self
            .files
            .inputs(command.program)
            .map_err(|_| super::fault("the command input inventory changed"))?;
        let now = SystemTime::now();
        let Ok(prepared) = source
            .prepare_previous_command(&self.run, &recipe, &inputs, &self.cache, now)
            .or_else(|_| source.prepare_command(&self.run, &recipe, &inputs, &self.cache, now))
        else {
            return Ok(None);
        };
        if driver.interrupt.requested() {
            return Ok(None);
        }
        match prepared.authorize_hit(
            now,
            self.live_check(driver, work, command.program, deadline),
        ) {
            Ok(Lookup::Hit(pass)) => {
                take_job(admitted)
                    .finish_unstarted("satisfied by a verified cached pass".into())?;
                let _ = prepared.record_hit(&pass);
                return Ok(Some(report::Result::hit(pass)));
            }
            Err(_) => {
                take_job(admitted)
                    .finish_unstarted("the cached result could not be revalidated".into())?;
                return Ok(Some(report::Result::retry()));
            }
            Ok(Lookup::Miss(_)) => {}
        }
        let Ok(recording) = prepared.begin_job(deadline, 256 * 1024, &self.executable) else {
            return Ok(None);
        };
        let job = take_job(admitted);
        let result = recording.run_job(
            job,
            input,
            driver.interrupt,
            self.files.old_enough(now),
            command.timeout,
            |trace| {
                let inputs = trace.inputs().clone();
                let files = self.files.clone();
                fast_gate_observe::probe::within(deadline, move || {
                    files.verify_trace(inputs, deadline)
                })
                .map_err(|_| {
                    Unkeyable("the live trace could not be compared to the checkout".into())
                })?
            },
        )?;
        Ok(Some(report::Result {
            decision: if result.published {
                Decision::Miss
            } else {
                Decision::Unkeyable
            },
            why: if result.published {
                "ran and saved a verified passing result"
            } else {
                "the protected command produced no reusable pass"
            },
            exit: result.exit,
            payload_status: result.payload_status,
            wall_ms: result.wall_ms,
            ran: true,
            fallback: result.fallback,
            output: result.output,
        }))
    }

    fn live_check(
        &self,
        driver: &Driver<'_, '_>,
        work: &Work<'_>,
        program: &Path,
        deadline: Instant,
    ) -> impl FnMut(&[PathBuf]) -> Result<LiveRevisions, Unkeyable> + Send + 'static {
        let recipe = driver.recipe;
        let limits = driver.queue.limits;
        let matches = work.matches.cloned();
        let files = self.files.clone();
        let program = files.root().join(program);
        let executable = self.executable.clone();
        let config_paths = work.loaded.consulted_files.clone();
        let include_globs = work.loaded.include_globs.clone();
        move |absent| {
            files.recheck_inventory()?;
            let config =
                recipe_revision::recheck(&config_paths, include_globs.as_ref(), deadline, || {
                    matches
                        .as_ref()
                        .and_then(|matches| crate::selection::load(matches).ok())
                        .is_some_and(|fresh| {
                            super::Recipe::new(&fresh, &limits) == recipe
                                && fresh.consulted_files == config_paths
                                && fresh.include_globs == include_globs
                        })
                })?;
            let source = files.credit_revision(absent, deadline)?;
            // The command's bytes and file identity are checked at both credit samples, so a
            // credited pass is for the same code that passed. A process that still holds the
            // executable open for writing makes the kernel refuse its next exec with ETXTBSY even
            // though the bytes match. That is a transient launch failure, not a verdict on the
            // code, so credit does not prove that no writer exists.
            executable.recheck(&program).map_err(|_| unavailable())?;
            Ok((source, config))
        }
    }
}

fn take_job(admitted: &mut Option<AdmittedJob>) -> AdmittedJob {
    admitted
        .take()
        .expect("the cache owns the exact admitted job")
}

fn unavailable() -> Unkeyable {
    Unkeyable("the native command's executable or machine facts could not be identified".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_invalidates_the_pinned_source_credit_sample() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("input");
        let git = std::process::Command::new("/usr/bin/git")
            .args(["init", "-q"])
            .current_dir(root.path())
            .status()
            .unwrap();
        assert!(git.success());
        std::fs::write(&path, b"A").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let files = source::Files::read(root.path(), 4096, deadline).unwrap();
        assert!(files.credit_revision(&[], deadline).is_ok());
        std::fs::write(path, b"B").unwrap();
        assert!(files.credit_revision(&[], deadline).is_err());
    }

    #[test]
    fn a_writer_held_open_does_not_refuse_credit_but_a_write_through_it_does() {
        use std::os::unix::fs::{FileExt, PermissionsExt};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("command");
        let git = std::process::Command::new("/usr/bin/git")
            .args(["init", "-q"])
            .current_dir(root.path())
            .status()
            .unwrap();
        assert!(git.success());
        std::fs::write(&path, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let files = source::Files::read(root.path(), 4096, deadline).unwrap();
        let writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert!(files.credit_revision(&[], deadline).is_ok());
        assert!(files.credit_revision(&[], deadline).is_ok());
        writer.write_all_at(b"#", 9).unwrap();
        assert!(files.credit_revision(&[], deadline).is_err());
    }
}
