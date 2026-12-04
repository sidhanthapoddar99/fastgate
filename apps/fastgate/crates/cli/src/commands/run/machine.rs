//! Start the runner inside the same owned tree as the lease. Only the starter can publish its
//! final output, once the queue has confirmed the runner and all of its children have ended.

use super::super::queue::{fixture_memory, project};
use crate::frame::emit::{self, Printed};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
mod jobs;
pub(super) use jobs::{any_eligible, ineligible, ordinary_lookup, tree};

use fastgate_config::{Loaded, RunKind};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_home::{Home, ProjectId};
use fastgate_queue::builds::Budget;
use fastgate_queue::launch::StartWait;
use fastgate_queue::{
    Ask, Class, Ended, Launch, Lease, Limits, Priority, Queue, Request, RunId, Wait,
};
use fastgate_run::contract::Filter;
use fastgate_run::machine::{Machine, Need, Share};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

const FIRST_MEMORY: u64 = 4 << 30;
const FIXTURE_MEMORY: &str = "FG_TEST_COLD_MEMORY_MIB";

pub(super) fn verify_scope(
    queue: &Queue,
    lease: &Lease,
    loaded: &Loaded,
    id: &ProjectId,
    targets: &[String],
    assigned_job: bool,
) -> Result<PathBuf, Failure> {
    let (cap, checkout_cap) = project::caps(queue, loaded, &mut Vec::new())?;
    let checkout = project::checkout_root(loaded)?;
    lease.verify_share(id.as_str(), &checkout, cap, checkout_cap)?;
    if !assigned_job {
        verify_command_widths(&loaded.config, targets, lease)?;
    }
    Ok(checkout)
}

pub(super) fn unleased() -> Failure {
    fault("the runner could not verify its enclosing lease")
}

pub(super) struct Reserved {
    lease: Lease,
    slice: Option<PathBuf>,
    borrowed: bool,
    gate_memory: Option<u64>,
}

impl Reserved {
    pub(super) fn new(
        lease: Lease,
        guard: fastgate_run::guard::Guard,
        worker: bool,
    ) -> Result<Self, Failure> {
        let slice = lease.enclosing_slice()?;
        if guard == fastgate_run::guard::Guard::Required && slice.is_none() {
            return Err(fastgate_run::guard::unavailable(
                "the machine queue has no user systemd slice",
            )
            .into());
        }
        // A supervisor can receive its own grant through the same inheritance handshake.
        let borrowed = !worker || lease.is_child_allocation() || lease.is_explicit_share();
        let gate_memory = if worker {
            lease.application_parent_target()?.and_then(|name| {
                use crate::commands::gate::Lane;
                (name == Lane::Suite.target() || name == Lane::Test.target())
                    .then(|| lease.memory())
            })
        } else {
            None
        };
        Ok(Self {
            lease,
            slice,
            borrowed,
            gate_memory,
        })
    }

    pub(super) fn postsubmit_lease(&self) -> &str {
        self.lease.run().as_str()
    }

    pub(super) fn borrows_enclosing_grant(&self) -> bool {
        self.borrowed
    }

    pub(super) fn build_cache(
        &self,
        home: &Path,
        deadline: fastgate_process::deadline::MonotonicDeadline,
    ) -> Result<fastgate_queue::builds::Cache, String> {
        let global = fastgate_config::load_global(home).map_err(|faults| {
            faults.first().map_or_else(
                || "machine configuration is unreadable".into(),
                |fault| fault.cause.clone(),
            )
        })?;
        let limits = Limits::from_config(&global.global.reserve).map_err(|d| d.cause)?;
        let machine = fastgate_queue::machine::probe().map_err(|d| d.cause)?;
        let budget =
            Budget::resolve(&global.global.builds, limits, &machine).map_err(|d| d.cause)?;
        match budget {
            Budget::Configured(0) => Err("the configured machine RAM build budget is zero".into()),
            Budget::MachineDefault(0) => {
                Err("the machine default leaves no RAM build budget".into())
            }
            _ => self.lease.ram_builds(budget.bytes(), deadline),
        }
    }

    pub(super) fn register_scratch(&self, path: &Path) -> Result<(), Failure> {
        Ok(self.lease.register_scratch(path)?)
    }

    pub(super) fn prepare_cache_leased(&self, root: &Path) -> bool {
        fastgate_run::session::prepare_cache_key(root)
            .is_ok_and(|key| self.lease.holds_exclusive_lock(&key))
    }

    pub(super) fn close_after_case_failure(
        &self,
        invocation: &fastgate_queue::model::Registration,
    ) -> fastgate_diag::Result<()> {
        self.lease.close_after_case_failure(invocation)
    }
}

struct ShareOf {
    width: u32,
    gate_memory: Option<u64>,
    lease_env: Vec<(String, String)>,
    slice: Option<PathBuf>,
    work_check: fastgate_run::machine::WorkCheck,
}

impl Machine for Reserved {
    fn reserve(&self, need: &Need) -> fastgate_diag::Result<Box<dyn Share>> {
        use fastgate_process::process::owned::WorkPhase;
        let check = self.lease.work_check();
        Ok(Box::new(ShareOf {
            width: self.lease.threads().min(need.threads),
            gate_memory: self.gate_memory,
            lease_env: self.lease.env(),
            slice: self.slice.clone(),
            work_check: std::sync::Arc::new(move |phase, deadline, allow| {
                check(phase == WorkPhase::Preflight, deadline, allow)
            }),
        }))
    }
}

impl Share for ShareOf {
    fn width(&self) -> u32 {
        self.width
    }

    fn gate_memory(&self) -> Option<u64> {
        self.gate_memory
    }

    fn queue(&self) -> &str {
        "machine"
    }

    fn lease_env(&self) -> &[(String, String)] {
        &self.lease_env
    }

    fn work_check(&self) -> Option<fastgate_run::machine::WorkCheck> {
        Some(self.work_check.clone())
    }

    fn hold_unit(&self) -> Option<fastgate_run::machine::HoldUnit> {
        self.slice.as_ref()?;
        Some(|dir, deadline, memory| {
            use fastgate_queue::scope::HeldUnit;
            use fastgate_run::machine::ScopeMemory;
            let unit = match memory {
                ScopeMemory::KillOnOom => HeldUnit::hold_until(dir, deadline)?,
                ScopeMemory::SeparateRecorder => HeldUnit::hold_recording_until(dir, deadline)?,
            };
            let name = dir.display().to_string();
            Ok(Box::new(move || {
                if unit.killed()? {
                    return Err(format!("systemd recorded an OOM kill in {name}"));
                }
                Ok(())
            }))
        })
    }

    fn slice(&self) -> Option<&Path> {
        self.slice.as_deref()
    }
}

pub(super) struct Work<'a> {
    pub loaded: &'a Loaded,
    pub project: &'a ProjectId,
    pub picked: &'a Picked,
    pub filter: Option<&'a Filter>,
    pub run_id: &'a str,
    /// When the command started; the history row keeps it, because the ID does not say it.
    pub started: std::time::SystemTime,
    pub commit: Option<&'a str>,
    pub rerun: &'a str,
    pub result_reuse: bool,
    pub tree_samples: Option<
        &'a std::collections::BTreeMap<
            fastgate_tree::Digest,
            crate::commands::worktree_cache::Draw,
        >,
    >,
    pub gate_samples: Option<&'a std::collections::BTreeSet<String>>,
    /// Whether a target that declares no inputs may be traced to key its pass. A trace changes how
    /// a program runs, and one that uses ptrace, as a leak checker or a debugger test does, then
    /// fails or hangs, so only a run that asks for it traces.
    pub trace_undeclared: bool,
    /// The checkout's hold, shared before the first command starts. `None` keeps the hold as it is.
    pub checkout: Option<&'a super::ordinary_cache::Hold>,
    pub matches: Option<&'a clap::ArgMatches>,
    pub fail_fast: bool,
    pub quiet: bool,
    pub prepare_audit: bool,
    pub cache_notes: &'a [crate::runview::cache::Note<'a>],
    pub explain_cache: bool,
    pub worker_command: Option<&'a [std::ffi::OsString]>,
}

impl Work<'_> {
    /// Shares the checkout before a command starts, because the command may take its lock too.
    fn share_checkout(&self) -> Result<(), Failure> {
        self.checkout
            .map_or(Ok(()), |hold| hold.share())
            .map_err(|why| {
                fault(format!(
                    "the checkout's lock could not be shared before a command started ({why})"
                ))
            })
    }

    fn worker_args(
        &self,
        plan: &(impl serde::Serialize + ?Sized),
        channel: Option<&crate::frame::events::worker::Address>,
    ) -> std::io::Result<Vec<std::ffi::OsString>> {
        match self.worker_command {
            Some(args) => crate::frame::worker_args_for(plan, channel, args.iter().cloned()),
            None => crate::frame::worker_args_with(plan, channel),
        }
    }
}

pub(super) fn launch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    mut warnings: Vec<Diagnostic>,
    work: Work<'_>,
) -> Result<Outcome, Failure> {
    if ctx.run_worker.is_some() {
        return Err(unleased());
    }
    let mut retry = None;
    if work.prepare_audit || (ctx.path.as_slice() == ["run"] && !work.picked.targets.is_empty()) {
        match jobs::select(home, &work) {
            Ok(selection) => match jobs::dispatch(
                ctx,
                home,
                queue,
                std::mem::take(&mut warnings),
                &work,
                selection,
            )? {
                jobs::Dispatch::Finished(outcome) => return Ok(*outcome),
                jobs::Dispatch::RetryPrepare(reasons) => {
                    retry = Some(RunId::generate());
                    warnings = reasons;
                }
            },
            Err(jobs::Refusal::Serial(why) | jobs::Refusal::Local(why)) if work.prepare_audit => {
                return Err(fault(why));
            }
            Err(jobs::Refusal::Local(why)) => {
                warnings.push(Diagnostic::warning(
                    &fastgate_diag::codes::run::SERIAL_PARTS,
                    format!("{why}. Each leaf will prepare separately"),
                ));
                retry = Some(RunId::new(work.run_id)?);
            }
            Err(jobs::Refusal::Serial(why)) => warnings.push(Diagnostic::warning(
                &fastgate_diag::codes::run::SERIAL_PARTS,
                why,
            )),
        }
    }
    if let Some(run) = retry {
        let work = Work {
            run_id: run.as_str(),
            ..work
        };
        let selection = jobs::local_prepares(&work)?;
        return match jobs::dispatch(ctx, home, queue, warnings, &work, selection)? {
            jobs::Dispatch::Finished(outcome) => Ok(*outcome),
            jobs::Dispatch::RetryPrepare(_) => {
                Err(fault("local prepares cannot request shared preparation"))
            }
        };
    }
    serial(ctx, home, queue, warnings, &work)
}

fn serial(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    mut warnings: Vec<Diagnostic>,
    work: &Work<'_>,
) -> Result<Outcome, Failure> {
    jobs::verify_serial_recipe(work)?;
    if let Some(live) = ctx.live {
        live.serial();
    }
    let mut scoped = queue.clone();
    scoped
        .disk_paths
        .extend(super::disks::selection(work.loaded, &work.picked.targets)?);
    let queue = &scoped;
    let (mut request, _) = request(queue, work, None, None, &mut warnings)?;
    fund_gate_worker(queue, work, &mut request)?;
    reserve_prepare_cache(&mut request, work, &work.picked.targets)?;
    serial_width(work, &mut request.ask);
    warnings.extend(
        queue
            .fit_default_memory(&mut request)
            .map_err(queue_fault)?,
    );
    if queue
        .disk_policy(&request.worktree)?
        .is_some_and(|policy| policy.needs_reclamation())
    {
        fastgate_run::folder::Scratch::sweep_only(home.root(), &mut warnings);
    }
    let (run, target) = (request.run.clone(), request.target.clone());
    let timeout = fastgate_run::session::start_budget(&work.loaded.config, &work.picked.targets);
    let mut lease = queue
        .admit(
            request,
            Wait::Until(StartWait::deadline_after(timeout)?),
            &mut |verdict| {
                ctx.admission.observe_in(queue, &run, &target, verdict);
            },
        )
        .map_err(queue_fault)?;
    let output = rustix::fs::memfd_create(c"fastgate-report", rustix::fs::MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(output_fault)?;
    let mut peaks = vec![None; work.picked.targets.len()];
    let finished = match supervised(ctx, &mut lease, &output, work, &mut peaks)? {
        Supervised::Ended(finished, interrupted) => (finished, interrupted),
        Supervised::Interrupted(fault) => {
            warnings.push(*fault);
            return Ok(Outcome::supervised(emit::failed(
                ctx.json,
                &ctx.path[0],
                &warnings,
                130,
            )));
        }
    };
    if matches!(finished.0.ended, Ended::Retired(_)) {
        fastgate_run::folder::Scratch::sweep_only(home.root(), &mut warnings);
    }
    let (outcome, mut timings) = finish(
        ctx,
        output,
        (&finished.0, finished.1),
        warnings,
        work.picked.targets.iter().zip(peaks),
    )?;
    if let Some(timing) = &mut timings
        && let [target] = work.picked.targets.as_slice()
    {
        timing.memory = fastgate_status::insights::MemorySample::from_finished(
            target,
            fastgate_status::insights::UnitKind::Test,
            lease.memory(),
            &finished.0,
        );
    }
    let waits = finished
        .0
        .handoff_wait
        .into_iter()
        .map(|mut wait| {
            let redactor = fastgate_run::session::run_redactor(&work.loaded.config, work.filter);
            wait.reason = redactor.apply(&wait.reason);
            (lease.run().clone(), wait)
        })
        .collect();
    let outcome = with_handoff_waits(ctx, outcome, waits)?;
    keep_timings(ctx, home, work, &outcome, timings.into_iter().collect());
    Ok(outcome)
}

fn keep_timings(
    ctx: &Ctx<'_>,
    home: &Home,
    work: &Work<'_>,
    outcome: &Outcome,
    rows: Vec<crate::runview::record::Pending>,
) {
    if rows.is_empty() {
        return;
    }
    use crate::runview::record::{self, History};
    if ctx.live.is_none() && work.worker_command.is_some() {
        if let Some(receipts) = ctx.insight_receipts {
            let mut receipts = receipts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            receipts.extend(rows.iter().filter_map(|row| row.memory.clone()).take(128));
        }
        // The native ladder consumes this verified run before its outer report is written.
        History {
            home: home.clone(),
            project: work.project.clone(),
            root: work.loaded.root.clone(),
            rows,
        }
        .settle(outcome.exit_code(true));
    } else {
        record::defer(ctx.live, home, work.project, &work.loaded.root, rows);
    }
}

fn reserve_prepare_cache(
    request: &mut Request,
    work: &Work<'_>,
    targets: &[String],
) -> Result<(), Failure> {
    let config = &work.loaded.config;
    let has_cache = targets.iter().any(|target| {
        config.runs[target]
            .prepare_output
            .as_ref()
            .is_some_and(|output| {
                !output.producer_private.is_empty() || !output.producer_private_files.is_empty()
            })
            && config
                .graph
                .leaves(target)
                .is_some_and(|leaves| leaves.iter().any(|leaf| !leaf.prepares.is_empty()))
    });
    if has_cache {
        let key =
            fastgate_run::session::prepare_cache_key(&work.loaded.root).map_err(output_fault)?;
        request
            .ask
            .locks
            .insert(key, fastgate_queue::model::LockMode::Exclusive);
    }
    Ok(())
}

pub(super) fn selected_leaves<'a>(
    config: &'a fastgate_config::Config,
    names: &'a [String],
) -> impl Iterator<Item = (&'a str, &'a fastgate_config::RunKind)> {
    let runs = &config.runs;
    names
        .iter()
        .flat_map(|name| match &runs[name].kind {
            fastgate_config::RunKind::Parts(parts) => parts.as_slice(),
            _ => std::slice::from_ref(name),
        })
        .map(|name| (name.as_str(), &runs[name].kind))
}

/// Serial targets share one lease, so the widest explicit command must fit.
pub(super) fn serial_width(work: &Work<'_>, ask: &mut Ask) {
    let mut all_explicit = !work.picked.targets.is_empty();
    for (_, kind) in selected_leaves(&work.loaded.config, &work.picked.targets) {
        match kind.command_width() {
            Some(width) => ask.threads_min = ask.threads_min.max(width),
            None => all_explicit = false,
        }
    }
    if all_explicit {
        ask.threads_max = ask.threads_min;
    }
}

pub(super) fn is_rust(kind: &RunKind) -> bool {
    matches!(kind, RunKind::CargoTest(_) | RunKind::Nextest(_))
}

fn verify_command_widths(
    config: &fastgate_config::Config,
    names: &[String],
    lease: &Lease,
) -> Result<(), Failure> {
    let held = lease.threads();
    for (name, kind) in selected_leaves(config, names) {
        if let Some(width) = kind.command_width()
            && width > held
        {
            return Err(fault(format!(
                "target `{name}` needs {width} threads, the enclosing lease holds {held}"
            )));
        }
    }
    Ok(())
}

pub(super) fn request(
    queue: &Queue,
    work: &Work<'_>,
    timing_key: Option<String>,
    workload: Option<String>,
    warnings: &mut Vec<Diagnostic>,
) -> Result<(Request, Option<fastgate_queue::history::WorkloadHistory>), Failure> {
    let project = work.project.as_str().to_owned();
    let (cap, checkout_cap) = project::caps(queue, work.loaded, warnings).map_err(|failure| {
        if let Some(diag) = failure.0.iter().find(|d| d.code.id == code::NO_BUDGET.id) {
            fault(&diag.cause)
        } else {
            failure
        }
    })?;
    let class = if work.filter.is_some() {
        Class::Edit
    } else {
        Class::Suite
    };
    let mut target = timing_key.unwrap_or_else(|| match work.picked.targets.as_slice() {
        [one] => format!("run:target:{one}"),
        _ => "run:targets".to_owned(),
    });
    if let [name] = work.picked.targets.as_slice() {
        match work.loaded.config.runs[name].kind {
            fastgate_config::RunKind::Nextest(_) => target.push_str(":nextest"),
            fastgate_config::RunKind::CargoTest(_) => target.push_str(":cargo-test"),
            fastgate_config::RunKind::Go(_) => target.push_str(":go"),
            _ => {}
        }
    }
    let history = workload
        .map(|digest| {
            target.push(':');
            target.push_str(&digest);
            queue.store.workload_history(&project, &target, class)
        })
        .transpose()?;
    let ceiling = memory_ceiling(queue, cap, checkout_cap)?;
    let memory = fixture_memory(queue, FIXTURE_MEMORY, FIRST_MEMORY).min(ceiling);
    let memory = queue.cold_memory_for_run(memory)?;
    let request = Request {
        run: RunId::new(work.run_id)?,
        project,
        target,
        worktree: project::checkout_root(work.loaded)?,
        class,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: u32::MAX,
            memory,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap,
        expected_ms: None,
        checkout_cap,
    };
    Ok((request, history))
}

pub(super) fn memory_ceiling(
    queue: &Queue,
    cap: fastgate_queue::Cap,
    checkout_cap: fastgate_queue::Cap,
) -> Result<u64, Failure> {
    let budget = queue
        .limits
        .budget(&queue.machine()?)
        .map_err(queue_fault)?;
    let limit = cap.strictest(checkout_cap).resolved(&budget);
    Ok(limit.memory.filter(|room| *room != 0).unwrap_or(u64::MAX))
}

fn fund_gate_worker(queue: &Queue, work: &Work<'_>, request: &mut Request) -> Result<(), Failure> {
    if work.worker_command.is_some() {
        if selected_leaves(&work.loaded.config, &work.picked.targets).any(|(_, kind)| is_rust(kind))
        {
            let (_, memory) = queue.gate_child_budget()?;
            let ceiling = memory_ceiling(queue, request.cap, request.checkout_cap)?;
            request.ask.memory = memory.min(ceiling);
            return Ok(());
        }
        let preferred = fixture_memory(queue, FIXTURE_MEMORY, FIRST_MEMORY);
        if preferred > request.ask.memory {
            let ceiling = memory_ceiling(queue, request.cap, request.checkout_cap)?;
            queue.raise_memory_from_history(request, preferred.min(ceiling))?;
        }
    }
    Ok(())
}

enum Supervised {
    Ended(Box<fastgate_queue::Finished>, bool),
    Interrupted(Box<Diagnostic>),
}

fn supervised(
    ctx: &Ctx<'_>,
    lease: &mut Lease,
    output: &File,
    work: &Work<'_>,
    peaks: &mut [Option<u64>],
) -> Result<Supervised, Failure> {
    let channel = crate::frame::events::worker::Channel::new(
        ctx.live,
        lease.run().as_str(),
        work.picked.targets.clone(),
        None,
    );
    let args = work
        .worker_args(
            &work.picked.targets,
            channel
                .as_ref()
                .map(crate::frame::events::worker::Channel::address),
        )
        .map_err(output_fault)?;
    let out = output.try_clone().map_err(output_fault)?;
    let interrupt = fastgate_queue::launch::Interrupt::catch().map_err(output_fault)?;
    let timeout = fastgate_run::session::start_budget(&work.loaded.config, &work.picked.targets);
    work.share_checkout()?;
    let finished = lease
        .launch_observed(&args, StartWait::For(timeout), &interrupt, |cmd| {
            cmd.stdout(out);
            if ctx.json {
                cmd.stderr(std::process::Stdio::null());
            }
        })
        .and_then(|launch| match launch {
            Launch::Started(mut started) => {
                if let Some(channel) = channel {
                    channel.observe(&mut started);
                }
                started
                    .wait_observed(&interrupt, |slice| sample_peaks(slice, work, peaks))
                    .map(Some)
            }
            Launch::Cancelled => Ok(None),
        });
    let interrupted = interrupt.requested();
    match finished {
        Ok(None)
        | Ok(Some(fastgate_queue::Finished {
            ended: Ended::Cancelled(None),
            ..
        })) if interrupted => Ok(Supervised::Interrupted(Box::new(Diagnostic::error(
            &code::CANCELLED,
            "the run was interrupted before it started",
        )))),
        Err(fault) if interrupted => Ok(Supervised::Interrupted(Box::new(
            (*fault).note("the run was interrupted and retirement was not proved"),
        ))),
        result => {
            let finished = result?.ok_or_else(|| {
                Diagnostic::error(&code::CANCELLED, "the run was cancelled before it started")
            })?;
            Ok(Supervised::Ended(Box::new(finished), interrupted))
        }
    }
}

fn sample_peaks(slice: &Path, work: &Work<'_>, peaks: &mut [Option<u64>]) {
    for (index, (name, peak)) in work.picked.targets.iter().zip(peaks).enumerate() {
        use fastgate_config::RunKind;
        let parts = match work.loaded.config.runs.get(name).map(|run| &run.kind) {
            Some(RunKind::Parts(parts)) => parts.len(),
            _ => 0,
        };
        let reading =
            fastgate_run::process::scope::leased_target_peak(slice, work.run_id, index, parts);
        *peak = (*peak).max(reading);
    }
}

fn finish<'a>(
    ctx: &Ctx<'_>,
    mut file: File,
    (finished, interrupted): (&fastgate_queue::Finished, bool),
    warnings: Vec<Diagnostic>,
    peaks: impl Iterator<Item = (&'a String, Option<u64>)>,
) -> Result<(Outcome, Option<crate::runview::record::Pending>), Failure> {
    let exit = match &finished.ended {
        Ended::Retired(why) => {
            let mut d = Diagnostic::error(&code::FLOOR_BROKEN, why);
            for (target, peak) in peaks {
                let peak = peak.map_or_else(|| "unmeasured".to_owned(), fastgate_queue::bytes);
                d.notes.push(format!("target {target} peak {peak}"));
            }
            if let Some(usage) = &finished.temp {
                d.notes.push(usage.summary());
            }
            return Ok((
                Outcome::new()
                    .field("tmpfs", &finished.temp)
                    .diagnostics(warnings)
                    .diagnostic(d),
                None,
            ));
        }
        Ended::NotRun(why) => return Err(fault(why.as_str())),
        Ended::Cancelled(_) if interrupted => 130,
        Ended::Cancelled(_) => {
            return Err(Diagnostic::error(&code::CANCELLED, "the run was cancelled").into());
        }
        Ended::Exited(status) if finished.left == 0 => status
            .code()
            .and_then(|c| u8::try_from(c).ok())
            .ok_or_else(|| fault(format!("the runner was stopped by {status}")))?,
        Ended::Exited(_) => return Err(fault("the runner left processes that had to be stopped")),
    };
    if exit == 130 || interrupted {
        return Ok((
            Outcome::supervised(emit::failed(ctx.json, &ctx.path[0], &[], 130)),
            None,
        ));
    }
    if ctx.path.as_slice() == ["run"] {
        return settled_run(ctx, file, exit, warnings, finished);
    }
    let mut stdout = String::new();
    file.rewind()
        .and_then(|()| file.read_to_string(&mut stdout))
        .map_err(output_fault)?;
    if stdout.is_empty() && (ctx.json || exit == 0) {
        return Err(fault("the runner supplied no final report"));
    }
    let printed = Printed {
        signal: None,
        run_document: None,
        stdout,
        stderr: String::new(),
        exit,
    };
    relay(
        ctx.json,
        &ctx.path[0],
        printed,
        warnings,
        finished.temp.as_ref(),
    )
    .map(|printed| (Outcome::supervised(printed), None))
}

fn settled_run(
    ctx: &Ctx<'_>,
    file: File,
    exit: u8,
    mut warnings: Vec<Diagnostic>,
    finished: &fastgate_queue::Finished,
) -> Result<(Outcome, Option<crate::runview::record::Pending>), Failure> {
    let (mut packet, _) = emit::read_job_packet(file).map_err(output_fault)?;
    if packet.document["exit_code"] != exit
        || packet.document["command"] != "run"
        || packet.document["ok"] != (exit == 0)
    {
        return Err(fault("the runner's final report contradicts its exit"));
    }
    let timings = match std::mem::take(&mut packet.timings) {
        emit::JobTimings::Pending(rows) if rows.matches(&packet.document) => Some(*rows),
        emit::JobTimings::Omitted => {
            warnings.extend(crate::runview::record::omission_warnings(
                &packet.document,
                "worker report limit",
            ));
            None
        }
        _ => None,
    };
    warnings.extend(crate::runview::cap::note(
        &packet.document,
        exit,
        finished.cap_at_peak,
    ));
    for warning in &warnings {
        let diagnostics = packet.document["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the runner's report has no diagnostics"))?;
        diagnostics.push(
            serde_json::to_value(fastgate_diag::render::json(warning)).map_err(output_fault)?,
        );
        packet
            .diagnostics
            .push_str(&fastgate_diag::render::text(warning));
    }
    if let Some(usage) = &finished.temp {
        packet.document["tmpfs"] = serde_json::to_value(usage).map_err(output_fault)?;
        packet.text.push_str(&usage.summary());
        packet.text.push('\n');
    }
    let printed = if ctx.json {
        Printed {
            signal: None,
            run_document: None,
            stdout: emit::bounded_run_json(&mut packet.document, emit::JOB_REPORT_LIMIT)
                .map_err(output_fault)?,
            stderr: String::new(),
            exit,
        }
    } else {
        Printed {
            signal: None,
            run_document: Some(packet.document),
            stdout: packet.text,
            stderr: packet.diagnostics,
            exit,
        }
    };
    Ok((Outcome::supervised(printed), timings))
}

fn relay(
    json: bool,
    command: &str,
    mut printed: Printed,
    warnings: Vec<Diagnostic>,
    temp: Option<&fastgate_queue::launch::TempUsage>,
) -> Result<Printed, Failure> {
    if !json {
        if let Some(usage) = temp {
            printed.stdout.push_str(&usage.summary());
            printed.stdout.push('\n');
        }
        printed.stderr = warnings.iter().map(fastgate_diag::render::text).collect();
        return Ok(printed);
    }
    let mut doc: serde_json::Value = serde_json::from_str(&printed.stdout).map_err(output_fault)?;
    if doc["exit_code"] != printed.exit
        || doc["ok"] != (printed.exit == 0)
        || doc["command"] != command
    {
        return Err(fault("the runner's final report contradicts its exit"));
    }
    if !warnings.is_empty() {
        let entries = doc["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the runner's report has no diagnostics"))?;
        for warning in &warnings {
            entries.push(
                serde_json::to_value(fastgate_diag::render::json(warning)).map_err(output_fault)?,
            );
        }
    }
    if let Some(usage) = temp {
        doc["tmpfs"] = serde_json::to_value(usage).map_err(output_fault)?;
    }
    if temp.is_some() || !warnings.is_empty() {
        printed.stdout = serde_json::to_string_pretty(&doc).map_err(output_fault)? + "\n";
    }
    Ok(printed)
}

fn with_handoff_waits(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    waits: std::collections::BTreeMap<RunId, fastgate_queue::launch::HandoffWait>,
) -> Result<Outcome, Failure> {
    if waits.is_empty() {
        return Ok(outcome);
    }
    let mut printed = emit::result(ctx.json, &ctx.path[0], Ok(outcome));
    if ctx.json {
        let mut doc: serde_json::Value =
            serde_json::from_str(&printed.stdout).map_err(output_fault)?;
        doc["handoff_waits"] = serde_json::to_value(&waits).map_err(output_fault)?;
        printed.stdout =
            emit::bounded_run_json(&mut doc, emit::JOB_REPORT_LIMIT).map_err(output_fault)?;
    } else {
        if let Some(doc) = &mut printed.run_document {
            doc["handoff_waits"] = serde_json::to_value(&waits).map_err(output_fault)?;
        }
        for (run, wait) in waits {
            printed.stderr.push_str(&format!(
                "run {run} retried handoff {} times over {} ms. Last reason: {}\n",
                wait.retries, wait.wait_ms, wait.reason,
            ));
        }
    }
    Ok(Outcome::supervised(printed))
}

fn queue_fault(d: Box<Diagnostic>) -> Failure {
    if d.exit_code() == 3 {
        d.into()
    } else {
        fault(&d.cause)
    }
}

pub(super) fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).into()
}

pub(super) fn output_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!(
        "the runner's final report could not be relayed: {why}"
    ))
}
