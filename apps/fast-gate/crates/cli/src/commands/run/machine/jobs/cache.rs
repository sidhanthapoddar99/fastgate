//! Reuse a whole command under the same job and protected source grant as its traced miss.

mod lane;
mod report;
mod source;

use super::{Driver, Failure, LeafOutcome, TargetJob, Work};
use crate::runview::cache::Decision;
use fast_gate_cache::{Cache, CommandRecipe, Context, LaneSource, Lookup, NativePolicy, Unkeyable};
use fast_gate_config::RunKind;
use fast_gate_observe::RunIdentity;
use fast_gate_process::sandbox::launch::DeclaredFacts;
use fast_gate_queue::jobs::lifecycle::AdmittedJob;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    num::NonZeroU64,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

pub(super) fn attempt(
    driver: &Driver<'_, '_>,
    work: &Work<'_>,
    plan: &TargetJob,
    input: &str,
    deadline: Instant,
    admitted: &mut Option<AdmittedJob>,
) -> Result<Option<LeafOutcome>, Failure> {
    let Some(run) = Eligible::check(work, &plan.target) else {
        return Ok(None);
    };
    if !driver.queue.scopes {
        return Ok(None);
    }
    let job = admitted
        .as_ref()
        .expect("the coordinator owns its admitted job");
    let Ok(preparation) = Prepared::new(driver, work, &run, job, deadline) else {
        return Ok(None);
    };
    if !same_recipe(driver, work) {
        let _ = preparation.lane.retire();
        return Ok(None);
    }
    let result = preparation.run(driver, &run, input, deadline, admitted);
    let retired = preparation.lane.retire();
    let Some(result) = result? else {
        return Ok(None);
    };
    report::deliver(driver, work, plan, result, retired.err()).map(Some)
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
        let RunKind::Command { argv, junit: false } = &run.kind else {
            return None;
        };
        if run.budget.is_some()
            || !run.wrap.is_empty()
            || run.cwd.as_ref().is_some_and(|cwd| cwd != &loaded.root)
        {
            return None;
        }
        let (program, rest) = argv.split_first()?;
        let program = Path::new(program.strip_prefix("./")?);
        let audit = &loaded.project.target.get(target)?.value.audit;
        let env = fast_gate_run::session::scrubbed_environment(run, audit.environment.as_deref()?)?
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

struct Prepared {
    lane: lane::Lane,
    cache: Cache,
    files: source::Files,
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
        let files = source::Files::read(&work.loaded.root, funded.get(), deadline)?;
        files.inputs(run.program)?;
        let helper = std::env::current_exe().map_err(|_| unavailable())?;
        let env = run.env.clone();
        let memory = grant.grant.memory;
        let (helper_digest, machine) = fast_gate_observe::probe::within(deadline, move || {
            let helper = Sha256::digest(std::fs::read("/proc/self/exe")?).into();
            let machine = DeclaredFacts::capture("fast-gate", &env, Some(memory))?;
            Ok::<_, std::io::Error>((helper, machine))
        })
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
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
        command: &Eligible<'_>,
        input: &str,
        deadline: Instant,
        admitted: &mut Option<AdmittedJob>,
    ) -> Result<Option<report::Result>, Failure> {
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
            checkout: None,
            path_arguments: &[],
        };
        let Ok(grant) = self.lane.claim(deadline) else {
            return Ok(None);
        };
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
        if let Ok(Lookup::Hit(pass)) = prepared.credit_hit(now, true) {
            admitted
                .take()
                .expect("the hit owns its admitted job")
                .finish_unstarted("satisfied by a verified cached pass".into())?;
            return Ok(Some(report::Result {
                decision: Decision::Hit,
                why: "reused a verified passing result",
                exit: 0,
                wall_ms: pass.wall_ms.unwrap_or_default(),
                ran: false,
            }));
        }
        let Ok(recording) = prepared.begin(deadline) else {
            return Ok(None);
        };
        let job = admitted
            .take()
            .expect("the sealed execution owns its admitted job");
        let result = recording.run_job(
            job,
            input,
            driver.interrupt,
            self.files.old_enough(now),
            command.timeout,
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
            wall_ms: result.wall_ms,
            ran: true,
        }))
    }
}

fn unavailable() -> Unkeyable {
    Unkeyable("the native command's executable or machine facts could not be identified".into())
}
