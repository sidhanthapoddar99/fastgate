pub(super) mod git;
pub(super) mod promotion;
mod version;

use super::{capture, exact, fault, io_fault, launch, preflight, presubmit};
use capture::Log;
use fastgate_diag::Result;
use fastgate_home::Home;
use fastgate_queue::landing::{
    Job, LandingQueue, Outcome, Postsubmit, PostsubmitVerdict, Verdict, Worker,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Instant;

pub(super) fn drain() -> Result<()> {
    let home = Home::open(&fastgate_home::locate()?)?;
    let queue = LandingQueue::open(&home)?;
    let worker = queue.worker_with_recovery(git::promoted)?;
    if queue.has_postsubmit()? {
        let _ = launch::start(home.root(), launch::POSTSUBMIT);
    }
    while let Some(job) = worker.next()? {
        let draft = draft(&job);
        let home = &job.home;
        let result = run(&worker, &job, &draft, home);
        let postsubmit =
            result.verdict == Verdict::Landed && result.previous_main != result.new_main;
        worker.finish(&job, result, postsubmit)?;
        if postsubmit && launch::start(home, launch::POSTSUBMIT).is_err() {
            let result = Postsubmit {
                name: "postsubmit launch".to_owned(),
                verdict: PostsubmitVerdict::CouldNotRun,
                elapsed_ms: 0,
                log: job.postsubmit_log.clone(),
            };
            queue.record_postsubmit(job.id, result)?;
        }
    }
    Ok(())
}

fn run(worker: &Worker<'_>, job: &Job, draft: &preflight::Draft, home: &Path) -> Outcome {
    let mut result = Outcome {
        verdict: Verdict::CouldNotRun,
        new_main: None,
        previous_main: None,
        gate_ms: 0,
        rung_ms: BTreeMap::new(),
        reason: None,
    };
    match Log::create(&job.log).map_err(io_fault).and_then(|mut log| {
        let action = Landing { job, draft, home };
        let answer = action.execute(worker, &mut log, &mut result);
        if let Err(why) = &answer {
            let _ = log.line(&why.to_string());
        }
        answer
    }) {
        Ok(()) => (),
        Err(why) => result.reason = Some(why.cause),
    }
    if result.rung_ms.is_empty() {
        result.rung_ms = capture::rungs(&job.log);
    }
    result
}

struct Landing<'a> {
    job: &'a Job,
    draft: &'a preflight::Draft,
    home: &'a Path,
}

impl Landing<'_> {
    fn execute(&self, worker: &Worker<'_>, log: &mut Log, result: &mut Outcome) -> Result<()> {
        let branch = &self.job.request.branch;
        let base = preflight::validate(self.draft, branch, &self.draft.head, None)?;
        let candidate = git::merge(self.draft, branch, &base, log)?;
        preflight::validate(self.draft, branch, &candidate, Some(&base))?;
        if !self.gate(&base, &candidate, log, result)? {
            return Ok(());
        }
        preflight::validate(self.draft, branch, &candidate, Some(&base))?;
        if self.job.request.prepare {
            result.verdict = Verdict::Prepared;
            return Ok(());
        }
        let final_head = version::raise(self, &base, &candidate, log)?;
        if final_head != candidate
            && !version::proved(self, &candidate, &final_head, log)
            && !self.gate(&base, &final_head, log, result)?
        {
            return Ok(());
        }
        let landed = Outcome {
            verdict: Verdict::Landed,
            new_main: Some(final_head.clone()),
            previous_main: Some(base.clone()),
            ..result.clone()
        };
        if final_head != base {
            worker.stage(self.job, landed.clone())?;
        }
        git::promote(self.job, self.draft, &base, &final_head, log)?;
        *result = landed;
        Ok(())
    }

    fn gate(&self, base: &str, head: &str, log: &mut Log, result: &mut Outcome) -> Result<bool> {
        let tree = git::tree(&self.draft.slot, head)?;
        let mut cmd = ctl(&self.draft.slot, self.home);
        let selected = presubmit::configure(&mut cmd, &self.draft.slot, base)?;
        if selected {
            cmd.env("GATE_NATIVE", "1");
            if self.job.request.prepare {
                cmd.env("FG_LANDING_IDLE", "1");
            }
        }
        let key = exact::key(&tree, head, base, &self.draft.slot, self.home, selected).ok();
        if !self.job.request.prepare
            && let Some(evidence) = key.as_deref().and_then(|key| exact::get(self.home, key))
        {
            result.rung_ms = evidence.rung_ms;
            log.line("exact landing tree already passed under these settings")
                .map_err(io_fault)?;
            return Ok(true);
        }
        let started = Instant::now();
        cmd.args(["gate", "--all", "--rerun"])
            .env("CTL_MERGE", "1")
            .env("FG_LANDING_QUEUE", "landing")
            .env("FG_LANDING_TIMINGS", "1");
        let status = log.run(&mut cmd).map_err(io_fault)?;
        result.gate_ms += capture::millis(started);
        result.rung_ms = capture::rungs(&self.job.log);
        if status.success()
            && selected
            && !presubmit::verified(&self.job.log, base, head).map_err(io_fault)?
        {
            return Err(fault(
                "the active gate did not prove the presubmit case selection",
            ));
        }
        self.settle_gate(
            base,
            head,
            &tree,
            (key.as_deref(), selected),
            status,
            result,
            log,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn settle_gate(
        &self,
        base: &str,
        head: &str,
        tree: &str,
        credit: (Option<&str>, bool),
        status: ExitStatus,
        result: &mut Outcome,
        log: &mut Log,
    ) -> Result<bool> {
        if !status.success() {
            result.verdict = gate_verdict(status);
            result.reason = Some(format!("landing gate returned {status}"));
            return Ok(false);
        }
        preflight::validate(self.draft, &self.job.request.branch, head, Some(base))?;
        let (key, selected) = credit;
        if let Some(key) = key
            && exact::key(tree, head, base, &self.draft.slot, self.home, selected)
                .is_ok_and(|after| after == key)
        {
            let evidence = exact::Evidence {
                rung_ms: result.rung_ms.clone(),
            };
            if let Err(why) = exact::save(self.home, key, &evidence) {
                if self.job.request.prepare {
                    return Err(why);
                }
                log.line(&format!("could not retain exact-tree evidence: {why}"))
                    .map_err(io_fault)?;
            }
        } else if self.job.request.prepare {
            return Err(fault(
                "the gate passed but the checkout settings could not be bound to an exact receipt",
            ));
        }
        Ok(true)
    }
}

fn gate_verdict(status: ExitStatus) -> Verdict {
    match status.code() {
        Some(1) => Verdict::Red,
        _ => Verdict::CouldNotRun,
    }
}

fn ctl(checkout: &Path, home: &Path) -> Command {
    let mut cmd = Command::new(checkout.join("ctl"));
    cmd.current_dir(checkout)
        .env_clear()
        .envs(launch::environment())
        .env(fastgate_home::HOME_ENV, home);
    cmd
}

pub(super) fn draft(job: &Job) -> preflight::Draft {
    let request = &job.request;
    preflight::Draft {
        repo: request.repository.clone(),
        slot: request.worktree.clone(),
        default: request.default_branch.clone(),
        base: request.base.clone(),
        head: request.head.clone(),
    }
}

pub(super) fn git_dir(checkout: &Path) -> Result<PathBuf> {
    Ok(fastgate_git::Repo::open_with(checkout, &fastgate_git::Inherited::default())?.git_dir)
}
