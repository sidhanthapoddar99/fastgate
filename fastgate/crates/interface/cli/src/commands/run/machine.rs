//! Start the runner inside the same owned tree as the lease. Only the starter can publish its
//! final output, once the queue has confirmed the runner and all of its children have ended.

use super::super::queue::project;
use crate::frame::emit::{self, Printed};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::frame::worker::BuildFolder;
use crate::runview::Picked;
pub(super) mod builds;
mod forecast;
mod jobs;
#[cfg(test)]
mod retirement_tests;

use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::launch::StartWait;
use fastgate_queue::{Ended, Launch, Lease, Queue};
use fastgate_run::contract::Filter;
use fastgate_run::machine::{Machine, Need, Share};
use fastgate_schedule::{Ask, Class, Priority, Request, Wait};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{Loaded, RunKind};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

const FIRST_MEMORY: u64 = 4 << 30;
const FIXTURE_MEMORY: &str = "FG_TEST_COLD_MEMORY_MIB";

pub(super) fn verify_scope(
    queue: &Queue,
    lease: &Lease,
    (loaded, opened): (&Loaded, &project::Checkout),
    id: &ProjectId,
    targets: &[String],
    assigned_job: bool,
) -> Result<PathBuf, Failure> {
    let (cap, checkout_cap) = project::caps(queue, loaded, &mut Vec::new())?;
    let checkout = opened.folder(loaded)?;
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
    /// The lease's slice and the worker's subtree inside it.
    slice: Option<(PathBuf, PathBuf)>,
    /// Whether the run's unit is held by a backend whose hard memory cap leaves no counts to read.
    uncounted_cap: bool,
    builds: BuildFolder,
    claimed: Option<fastgate_queue::builds::Cache>,
    width: u32,
    gate_memory: Option<u64>,
}

/// Whether `lease` is a native gate's own grant.
fn is_gate(lease: &Lease) -> bool {
    lease.record().ticket.who.target == crate::commands::gate::TARGET
}

/// Whether a run's unit holds a kernel memory cap, from what its backend declares. Only a Job can
/// hold one that its probe could not show, so an unread Job cap counts as held.
fn kernel_cap(declared: &fastgate_exec::capabilities::Declared) -> bool {
    use fastgate_exec::capabilities::{Enforcement, Kind, Probed};
    match &declared.memory_cap {
        Probed::Known(Enforcement::Kernel) => true,
        Probed::Known(_) => false,
        Probed::Unread(_) => declared.backend == Kind::Job,
    }
}

impl Reserved {
    pub(super) fn new(
        lease: Lease,
        guard: fastgate_exec::process::guard::Guard,
        worker: bool,
        width: Option<u32>,
    ) -> Result<Self, Failure> {
        use fastgate_exec::capabilities::{Asked, Declared, Enforcement, Kind, Probed, plan};
        let slice = worker_dirs(&lease)?;
        let mut uncounted_cap = false;
        let held = match (&slice, lease.held_unit()?) {
            (Some(_), _) => Declared::lease(Kind::Systemd, Probed::Known(Enforcement::Kernel)),
            // The launcher's own unit holds what this host's backend declares.
            (None, true) => {
                let host = fastgate_exec::isolation::host::declared(false);
                // Only a slice's counts are read here, so a held unit's kernel cap counts none.
                uncounted_cap = kernel_cap(&host);
                Declared::lease(host.backend, host.memory_cap)
            }
            (None, false) => Declared::lease(Kind::Group, Probed::Known(Enforcement::Absent)),
        };
        if let Err(refusal) = plan(&held, &Asked::memory(), guard) {
            return Err(
                fastgate_exec::process::guard::unavailable(&refused_in_lease(
                    refusal,
                    "the machine queue has no user systemd slice",
                ))
                .into(),
            );
        }
        let gate_memory = (worker && is_gate(&lease)).then(|| lease.memory());
        let width = width.map_or_else(|| lease.threads(), |width| width.min(lease.threads()));
        Ok(Self {
            lease,
            slice,
            uncounted_cap,
            builds: BuildFolder::Disk("no Cargo build was placed".into()),
            claimed: None,
            width,
            gate_memory,
        })
    }

    /// Whether the run's unit kept clear of its hard memory cap until now, read after this
    /// process's targets have ended: the slice's own memory events, which its launcher reads at
    /// the run's end, and any process below it killed for memory. A hit the launcher counts later
    /// comes from work still running, not from these targets. `Err` says why no pass may be
    /// stored: the cap was hit, a process was killed for memory, a count could not be read, or the
    /// unit's backend counts no hits. A unit with no hard cap is clear.
    pub(super) fn memory_cap_clear(&self) -> Result<(), String> {
        if let Some((slice, _)) = &self.slice {
            let hits = fastgate_exec::isolation::slice_cap_hits(slice).map_err(|why| {
                format!("the run's memory cap counts could not be read ({why}), so its pass is not stored")
            })?;
            if hits.any() {
                return Err(format!(
                    "the run hit its hard memory cap ({} max events, OOM count {}, {} OOM kills), so its pass is not stored",
                    hits.max, hits.oom, hits.kills
                ));
            }
            // A test can pass with a child the kernel or systemd-oomd killed, so a kill anywhere
            // under the run's unit keeps every pass of the run out of the store.
            let killed = fastgate_exec::isolation::slice_memory_kills(slice).map_err(|why| {
                format!(
                    "the run's memory kills could not be read ({why}), so its pass is not stored"
                )
            })?;
            if let Some(why) = killed {
                return Err(format!("{why}, so the run's pass is not stored"));
            }
        } else if self.uncounted_cap {
            return Err(
                "the run's unit has a hard memory cap that counts none of its hits, so its pass is not stored"
                    .into(),
            );
        }
        Ok(())
    }

    /// The memory limit of a gate's grant, which caps the compiler jobs any build may run.
    pub(super) fn gate_memory(&self) -> Option<u64> {
        self.gate_memory
    }

    /// Settles where this process's Cargo builds go: where its coordinator said, or in the RAM
    /// folder it claims itself for `targets`, whose bytes come out of a gate's memory.
    pub(super) fn place_builds(
        &mut self,
        (job, worker): (Option<&crate::frame::TargetJob>, bool),
        home: &Path,
        config: &fastgate_workspace::config::Config,
        targets: &[String],
    ) {
        self.builds = match job {
            Some(job) => job.builds.clone(),
            None => {
                let claim = builds::claim(&self.lease, worker, home, config, targets);
                let folder = builds::folder(&claim);
                self.claimed = claim.ok();
                folder
            }
        };
        if let BuildFolder::Ram { growth, .. } = &self.builds {
            self.gate_memory = self.gate_memory.map(|all| all.saturating_sub(*growth));
        }
    }

    pub(super) fn build_cache(&self) -> Result<&Path, &str> {
        match &self.builds {
            BuildFolder::Ram { path, .. } => Ok(path),
            BuildFolder::Disk(why) => Err(why),
        }
    }

    /// The RAM folder, when this process claimed it.
    pub(super) fn claimed_builds(&self) -> Option<&fastgate_queue::builds::Cache> {
        self.claimed.as_ref()
    }

    pub(super) fn register_scratch(&self, path: &Path) -> Result<(), Failure> {
        Ok(self.lease.register_scratch(path)?)
    }
}

/// The worker's capture subtree as the unit its captures nest in.
pub(super) fn worker_unit(
    lease: &Lease,
) -> Result<Option<fastgate_exec::isolation::Unit>, Failure> {
    Ok(worker_dirs(lease)?.and_then(|(root, dir)| lease_unit(lease, &root, dir)))
}

/// The `limits` field a report of work inside `lease` gives, read from the lease's unit. A unit
/// that cannot be read names no limits here; the worker's own checks of its lease report that.
pub(crate) fn lease_limits(lease: &Lease) -> Option<serde_json::Value> {
    let unit = worker_unit(lease).ok().flatten()?;
    crate::runview::limits::field(unit.limits().as_ref())
}

/// `dir`, inside `lease`'s slice at `root`, as a unit with the limits read back from `root`, on a
/// host whose leases are slices.
pub(crate) fn lease_unit(
    lease: &Lease,
    root: &Path,
    dir: PathBuf,
) -> Option<fastgate_exec::isolation::Unit> {
    fastgate_exec::isolation::Unit::enclosing_lease_slice(dir, lease.slice_applied(root))
}

/// The words for a refusal of a command inside its lease: `guard` for a required guard the lease
/// cannot hold, else the refusal's own words.
fn refused_in_lease(refusal: fastgate_exec::capabilities::Refusal, guard: &str) -> String {
    match refusal {
        fastgate_exec::capabilities::Refusal::MemoryGuard => guard.to_owned(),
        other => other.to_string(),
    }
}

/// Keep a worker's tools inside its own capture subtree, which is nested in the verified lease:
/// the lease's slice and that subtree.
fn worker_dirs(lease: &Lease) -> Result<Option<(PathBuf, PathBuf)>, Failure> {
    let Some(root) = lease.enclosing_slice()? else {
        return Ok(None);
    };
    let own = fastgate_queue::machine::cgroup::own()?;
    let parent = own
        .parent()
        .filter(|dir| dir.starts_with(&root))
        .ok_or_else(|| fault("the worker is outside its verified run slice"))?
        .to_owned();
    Ok(Some((root, parent)))
}

struct ShareOf {
    width: u32,
    gate_memory: Option<u64>,
    lease_env: Vec<(String, String)>,
    unit: Option<fastgate_exec::isolation::Unit>,
    work_check: fastgate_run::machine::WorkCheck,
}

impl Machine for Reserved {
    fn reserve(&self, need: &Need) -> fastgate_diag::Result<Box<dyn Share>> {
        use fastgate_exec::process::owned::WorkPhase;
        let check = self.lease.work_check();
        let width = self.width.min(need.threads);
        let env = self
            .lease
            .env()
            .into_iter()
            .map(|(name, mut value)| {
                if name == fastgate_base::env::THREADS_ENV
                    || fastgate_base::env::TOOL_WIDTH_ENV_NAMES.contains(&name.as_str())
                {
                    value = width.to_string();
                }
                (name, value)
            })
            .collect();
        Ok(Box::new(ShareOf {
            width,
            gate_memory: self.gate_memory,
            lease_env: env,
            unit: self
                .slice
                .clone()
                .and_then(|(root, dir)| lease_unit(&self.lease, &root, dir)),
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

    fn unit(&self) -> Option<&fastgate_exec::isolation::Unit> {
        self.unit.as_ref()
    }

    fn staging_logs(&self) -> std::io::Result<Option<PathBuf>> {
        fastgate_queue::launch::TempDirectories::staging_logs()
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
    pub fail_fast: bool,
    pub explain_cache: bool,
    pub worker_command: Option<&'a [std::ffi::OsString]>,
    pub write_cap: Option<u64>,
    /// The project's Git checkout, opened once for the whole command.
    pub checkout: &'a project::Checkout,
    /// Which targets may reuse a verified pass, and the arguments the run's decisions reload its
    /// config with; `None` when the run reuses nothing or its workers decide reuse alone.
    pub reuse: Option<(fastgate_run::verdict_cache::Mode, &'a clap::ArgMatches)>,
}

impl Work<'_> {
    fn worker_args(
        &self,
        plan: &crate::frame::WorkerPlan,
        channel: Option<&fastgate_link::events::Endpoint>,
    ) -> std::io::Result<Vec<std::ffi::OsString>> {
        match self.worker_command {
            Some(args) => crate::frame::worker_args_for(plan, channel, args.iter().cloned()),
            None => {
                let mut replay =
                    crate::frame::strip_trace_args(crate::commands::gate::replay_args()).peekable();
                if replay.next_if(|word| word == "__run").is_some() {
                    let _ = replay.next();
                    if replay.next_if(|word| word == "__live").is_some() {
                        let _ = replay.next();
                    }
                }
                crate::frame::worker_args_for(plan, channel, replay)
            }
        }
    }
}

/// A worker on a host whose backend has no polite stop hears of its run's cancel from no signal:
/// it reads the run's cancel mark itself and stops as a signal would, ending its producers and
/// reporting before its launcher's grace ends in a kill. A mark it cannot read leaves the stop to
/// the launcher, which reads the same mark.
pub(super) fn stop_on_cancel(lease: &Lease) -> Result<(), Failure> {
    let Ok(host) = fastgate_exec::isolation::Backend::host() else {
        return Ok(());
    };
    if host.kind().polite_stop() {
        return Ok(());
    }
    let probe = lease.cancel_probe();
    fastgate_exec::process::owned::stop_when(move || matches!(probe.placed(), Ok(true)))
        .map_err(fault)
}

pub(super) fn coordinate(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    lease: &Lease,
    work: &Work<'_>,
) -> Result<Option<Outcome>, Failure> {
    if let Some(graph) = graph(work) {
        return jobs::dispatch(ctx, home, lease, &queue.limits, work, graph).map(Some);
    }
    Ok(None)
}

fn graph(work: &Work<'_>) -> Option<fastgate_run::session::graph::Graph<RunId>> {
    if work.write_cap.is_some() {
        return None;
    }
    let graph = jobs::select(work).ok()?;
    (graph.nodes().count() > 1 || jobs::verify_serial_recipe(work).is_err()).then_some(graph)
}

pub(super) fn launch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    warnings: Vec<Diagnostic>,
    work: Work<'_>,
) -> Result<Outcome, Failure> {
    if ctx.run_worker.is_some() {
        return Err(unleased());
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
    let graph = graph(work);
    let mut scoped = queue.clone();
    if graph.is_none() {
        jobs::verify_serial_recipe(work)?;
        if let Err(why) = jobs::select(work) {
            warnings.push(Diagnostic::warning(
                &fastgate_diag::codes::run::SERIAL_PARTS,
                why,
            ));
        }
        if let Some(live) = ctx.live {
            live.serial();
        }
        scoped
            .disk_paths
            .extend(super::disks::selection(work.loaded, &work.picked.targets)?);
    } else {
        scoped.disk_paths.push(work.loaded.root.clone());
        let mut selected = scoped.clone();
        selected
            .disk_paths
            .extend(super::disks::selection(work.loaded, &work.picked.targets)?);
        let checkout = work.checkout.folder(work.loaded)?;
        if let Some(policy) = selected.disk_policy(&checkout)?
            && let Some(reason) = fastgate_queue::disk::blocked(&policy)
        {
            return Err(fault(fastgate_schedule::reason::reason_text(&reason)));
        }
    }
    let queue = &scoped;
    let mut request = request(queue, work, &mut warnings)?;
    serial_width(work, &mut request.ask);
    if let Some(graph) = &graph {
        request.ask.threads_max = jobs::max_width(work, graph).max(request.ask.threads_min);
        let (threads, memory) = queue.stable_capacity(&request)?;
        let jobs = graph.nodes().count() as u64;
        request.ask.memory = request
            .ask
            .memory
            .saturating_mul(jobs.min(u64::from(threads)).max(1))
            .min(memory);
    }
    let (history, interrupt, mut lease) = {
        let _admit = fastgate_base::trace::span("queue_admission");
        let history = forecast::load(queue, work, &mut request)?;
        warnings.extend(
            queue
                .fit_default_memory(&mut request)
                .map_err(queue_fault)?,
        );
        if queue
            .disk_policy(&request.worktree)?
            .is_some_and(|policy| fastgate_queue::disk::needs_reclamation(&policy))
        {
            fastgate_exec::scratch::Scratch::sweep_only(&mut warnings);
        }
        let run = request.run.clone();
        let target = match work.picked.targets.as_slice() {
            [target] => target.as_str(),
            _ => "run:targets",
        };
        let timeout =
            fastgate_run::session::start_budget(&work.loaded.config, &work.picked.targets);
        let interrupt = fastgate_queue::launch::Interrupt::catch().map_err(output_fault)?;
        let admitted = queue.admit_observed(
            request,
            Wait::Until(StartWait::deadline_after(timeout)?),
            &interrupt,
            &mut |verdict| ctx.admission.observe_in(queue, &run, target, verdict),
        );
        if interrupt.requested() {
            warnings.push(Diagnostic::error(
                &code::CANCELLED,
                "the run was interrupted before it started",
            ));
            return Ok(Outcome::supervised(emit::failed(
                ctx.json,
                &ctx.path[0],
                &warnings,
                130,
            )));
        }
        (history, interrupt, admitted.map_err(queue_fault)?)
    };
    if let Some(live) = ctx.live {
        live.granted(lease.memory());
    }
    let (plan, output) = {
        let _setup = fastgate_base::trace::span("run_setup");
        let plan = crate::frame::WorkerPlan::Run {
            targets: work.picked.targets.clone(),
            coordinator: None,
        };
        let output =
            crate::frame::worker::Recipe::new(work.loaded, &queue.limits, &work.picked.rust_scopes)
                .bind(&plan)
                .and_then(|recipe| recipe.report(c"fastgate-report"))
                .map_err(output_fault)?
                .into_file();
        (plan, output)
    };
    let mut peaks = vec![None; work.picked.targets.len()];
    fastgate_base::trace::record_worker_process();
    let finished = match supervised(
        ctx, &mut lease, &output, work, &plan, &interrupt, &mut peaks,
    )? {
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
        let _retire = fastgate_base::trace::span("scope_retire");
        fastgate_exec::scratch::Scratch::sweep_only(&mut warnings);
    }
    let (outcome, mut timings) = finish(
        ctx,
        output,
        (&finished.0, finished.1),
        warnings,
        work.picked.targets.iter().zip(peaks),
    )?;
    let _report = fastgate_base::trace::span("report");
    forecast::record(history, &finished.0, outcome.exit_code(ctx.json));
    if let Some(timing) = &mut timings
        && let [target] = work.picked.targets.as_slice()
    {
        timing.memory = crate::commands::insights::memory_sample(
            target,
            fastgate_analytics::insights::UnitKind::Test,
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

pub(super) fn gate_launch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    lease: &Lease,
    work: &Work<'_>,
) -> Result<Outcome, Failure> {
    use fastgate_exec::process::{
        capture::{ObservedExit, Session},
        owned::WorkPhase,
    };
    use std::process::Command;

    let parent = worker_unit(lease)?;
    let capture = Session::under(parent.as_ref(), |path| {
        lease.register_scratch(path).map_err(|fault| fault.cause)
    })
    .map_err(jobs::capture_fault)?;
    let plan = crate::frame::WorkerPlan::Run {
        targets: work.picked.targets.clone(),
        coordinator: Some(crate::frame::worker::Coordinator::current(RunId::new(
            work.run_id,
        )?)?),
    };
    let report =
        crate::frame::worker::Recipe::new(work.loaded, &queue.limits, &work.picked.rust_scopes)
            .bind(&plan)
            .and_then(|recipe| recipe.report(c"fastgate-gate-tests"))
            .map_err(output_fault)?
            .into_file();
    let words = work.worker_args(&plan, None).map_err(output_fault)?;
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]);
    let check = lease.work_check();
    let check = |phase, deadline, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        check(phase == WorkPhase::Preflight, deadline, allow)
    };
    let out = report.try_clone().map_err(output_fault)?;
    let timeout = fastgate_run::session::start_budget(&work.loaded.config, &work.picked.targets);
    let interrupt = fastgate_queue::launch::Interrupt::catch().map_err(output_fault)?;
    let result = capture
        .run_redirected_observed(&command, timeout, Some(out), &check, &mut |_| {
            interrupt.requested()
        })
        .exit;
    let exit = match result.map_err(jobs::capture_fault)? {
        ObservedExit::Exited(Some(exit)) => u8::try_from(exit).map_err(output_fault)?,
        ObservedExit::Exited(None) if interrupt.requested() => 130,
        ObservedExit::Exited(None) => return Err(fault("the gate's test worker supplied no exit")),
        ObservedExit::Stopped => 130,
    };
    let (outcome, timing) = match settled_run(ctx, report, exit, Vec::new(), None) {
        Ok(proved) => proved,
        Err(_) if exit == 130 => (
            Outcome::supervised(emit::failed(ctx.json, "run", &[], 130)),
            None,
        ),
        Err(fault) => return Err(fault),
    };
    keep_timings(ctx, home, work, &outcome, timing.into_iter().collect());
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
        let history = History {
            home: home.clone(),
            project: work.project.clone(),
            root: work.loaded.root.clone(),
            rows,
        };
        record::settle(Some(history), None, outcome.exit_code(true));
    } else {
        record::defer(ctx.live, home, work.project, &work.loaded.root, rows);
    }
}

pub(super) fn selected_leaves<'a>(
    config: &'a fastgate_workspace::config::Config,
    names: &'a [String],
) -> impl Iterator<Item = (&'a str, &'a fastgate_workspace::config::RunKind)> {
    let runs = &config.runs;
    names
        .iter()
        .flat_map(|name| match &runs[name].kind {
            fastgate_workspace::config::RunKind::Parts(parts) => parts.as_slice(),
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
    matches!(kind, RunKind::Rust(_))
}

fn verify_command_widths(
    config: &fastgate_workspace::config::Config,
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
    warnings: &mut Vec<Diagnostic>,
) -> Result<Request, Failure> {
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
    let mut target = match work.picked.targets.as_slice() {
        [one] => format!("run:target:{one}"),
        _ => "run:targets".to_owned(),
    };
    if let [name] = work.picked.targets.as_slice() {
        match work.loaded.config.runs[name].kind {
            fastgate_workspace::config::RunKind::Rust(_) => target.push_str(":rust"),
            fastgate_workspace::config::RunKind::Go(_) => target.push_str(":go"),
            _ => {}
        }
    }
    let ceiling = memory_ceiling(queue, cap, checkout_cap)?;
    let memory = queue
        .fixture_memory(FIXTURE_MEMORY, FIRST_MEMORY)
        .min(ceiling);
    let memory = queue.cold_memory_for_run(memory)?;
    Ok(Request {
        run: RunId::new(work.run_id)?,
        project,
        target,
        worktree: work.checkout.folder(work.loaded)?,
        class,
        priority: Priority::Normal,
        ask: Ask::resources(u32::MAX, memory),
        cap,
        expected_ms: None,
        memory_estimate: None,
        checkout_cap,
    })
}

pub(super) fn memory_ceiling(
    queue: &Queue,
    cap: fastgate_schedule::Cap,
    checkout_cap: fastgate_schedule::Cap,
) -> Result<u64, Failure> {
    let budget = queue
        .limits
        .budget(&queue.machine()?)
        .map_err(queue_fault)?;
    Ok(budget.memory_ceiling(cap, checkout_cap))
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
    plan: &crate::frame::WorkerPlan,
    interrupt: &fastgate_queue::launch::Interrupt,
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
            plan,
            channel
                .as_ref()
                .map(crate::frame::events::worker::Channel::address),
        )
        .map_err(output_fault)?;
    let out = output.try_clone().map_err(output_fault)?;
    let timeout = fastgate_run::session::start_budget(&work.loaded.config, &work.picked.targets);
    let finished = lease
        .launch_observed_with_write_cap(
            &args,
            StartWait::For(timeout),
            interrupt,
            work.write_cap,
            |cmd| {
                cmd.stdout(out);
                if ctx.json {
                    cmd.stderr(std::process::Stdio::null());
                }
            },
        )
        .and_then(|launch| match launch {
            Launch::Started(mut started) => {
                if let Some(channel) = channel {
                    channel.observe(&mut started);
                }
                let observe = |slice: &Path| sample_peaks(slice, work, peaks);
                if graph(work).is_some() {
                    started.wait_for_coordinator(interrupt, observe)
                } else {
                    started.wait_observed(interrupt, observe)
                }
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
        })) if interrupted => Ok(Supervised::Interrupted(
            Diagnostic::error(
                &code::CANCELLED,
                "the run was interrupted before it started",
            )
            .boxed(),
        )),
        Err(fault) if interrupted => Ok(Supervised::Interrupted(
            (*fault)
                .note("the run was interrupted and retirement was not proved")
                .boxed(),
        )),
        result => {
            let finished = result?.ok_or_else(|| {
                Diagnostic::error(&code::CANCELLED, "the run was cancelled before it started")
            })?;
            if work.write_cap.is_some()
                && finished.write_cap.is_none()
                && matches!(finished.ended, Ended::Exited(_) | Ended::Retired(_))
            {
                return Err(fault("the launcher did not acknowledge its write cap"));
            }
            Ok(Supervised::Ended(Box::new(finished), interrupted))
        }
    }
}

fn sample_peaks(slice: &Path, work: &Work<'_>, peaks: &mut [Option<u64>]) {
    for (index, (name, peak)) in work.picked.targets.iter().zip(peaks).enumerate() {
        use fastgate_workspace::config::RunKind;
        let parts = match work.loaded.config.runs.get(name).map(|run| &run.kind) {
            Some(RunKind::Parts(parts)) => parts.len(),
            _ => 0,
        };
        let reading =
            fastgate_exec::isolation::leased_target_peak(slice, work.run_id, index, parts);
        *peak = (*peak).max(reading);
    }
}

/// The code a launcher's retirement is reported under, told by the words it begins with.
fn retirement_code(why: &str) -> &'static fastgate_diag::Code {
    use fastgate_queue::launch::{MEMORY_BUDGET_KILLED, WRITE_CAP_EXCEEDED};
    if why.starts_with(WRITE_CAP_EXCEEDED) {
        &code::COMMAND_NOT_RUN
    } else if why.starts_with(MEMORY_BUDGET_KILLED) {
        &code::MEMORY_BUDGET_KILLED
    } else {
        &code::FLOOR_BROKEN
    }
}

fn finish<'a>(
    ctx: &Ctx<'_>,
    mut file: File,
    (finished, interrupted): (&fastgate_queue::Finished, bool),
    mut warnings: Vec<Diagnostic>,
    peaks: impl Iterator<Item = (&'a String, Option<u64>)>,
) -> Result<(Outcome, Option<crate::runview::record::Pending>), Failure> {
    let exit = match &finished.ended {
        Ended::Retired(why) => {
            let mut d = Diagnostic::error(retirement_code(why), why);
            if let Some(mode) = finished.write_cap {
                d.notes.push(format!("write cap: {mode}"));
            }
            for (target, peak) in peaks {
                let peak =
                    peak.map_or_else(|| "unmeasured".to_owned(), fastgate_base::format::bytes);
                d.notes.push(format!("target {target} peak {peak}"));
            }
            if let Some(usage) = &finished.temp {
                d.notes.push(usage.summary());
            }
            let mut outcome = Outcome::new().field("tmpfs", &finished.temp);
            if let Some(mode) = finished.write_cap {
                outcome = outcome.field("write_cap", mode);
            }
            return Ok((outcome.diagnostics(warnings).diagnostic(d), None));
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
    warnings.extend(finished.limit_warning(0));
    if exit == 130 || interrupted {
        if ctx.path.as_slice() == ["run"] {
            match settled_run(
                ctx,
                file.try_clone().map_err(output_fault)?,
                130,
                warnings.clone(),
                Some(finished),
            ) {
                Ok(partial) => return Ok(partial),
                Err(partial) => warnings.extend(partial.0),
            }
        }
        return Ok((
            Outcome::supervised(emit::failed(ctx.json, &ctx.path[0], &warnings, 130)),
            None,
        ));
    }
    if ctx.path.as_slice() == ["run"] {
        return settled_run(ctx, file, exit, warnings, Some(finished));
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
    finished: Option<&fastgate_queue::Finished>,
) -> Result<(Outcome, Option<crate::runview::record::Pending>), Failure> {
    let _report = fastgate_base::trace::span("report");
    let (mut packet, _) = emit::read_job_packet(file).map_err(output_fault)?;
    fastgate_base::trace::merge_settled(std::mem::take(&mut packet.trace));
    if packet.document["exit_code"] != exit
        || packet.document["command"] != "run"
        || packet.document["ok"] != (exit == 0)
    {
        return Err(fault("the runner's final report contradicts its exit"));
    }
    let timings = match std::mem::take(&mut packet.timings) {
        emit::JobTimings::Pending(rows) if rows.matches_subset(&packet.document) => Some(*rows),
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
        finished.and_then(|f| f.cap_at_peak),
    ));
    for warning in &warnings {
        let diagnostics = packet.document["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the runner's report has no diagnostics"))?;
        let rendered =
            serde_json::to_value(crate::frame::render::json(warning)).map_err(output_fault)?;
        if !diagnostics.contains(&rendered) {
            diagnostics.push(rendered);
            packet
                .diagnostics
                .push_str(&crate::frame::render::text(warning));
        }
    }
    if let Some(usage) = finished.and_then(|f| f.temp.as_ref()) {
        packet.document["tmpfs"] = serde_json::to_value(usage).map_err(output_fault)?;
        packet.text.push_str(&usage.summary());
        packet.text.push('\n');
    }
    if let Some(mode) = finished.and_then(|f| f.write_cap) {
        packet.document["write_cap"] = serde_json::Value::from(mode);
        packet.text.push_str(&format!("write cap: {mode}\n"));
    }
    let printed = render_report(ctx.json, exit, packet.document, |_| {
        (packet.text, packet.diagnostics)
    })?;
    Ok((Outcome::supervised(printed), timings))
}

/// Render a settled run document within the shared worker output limit.
fn render_report(
    json: bool,
    exit: u8,
    mut document: serde_json::Value,
    human: impl FnOnce(&serde_json::Value) -> (String, String),
) -> Result<Printed, Failure> {
    let (stdout, stderr, run_document) = if json {
        (
            emit::bounded_run_json(&mut document, emit::JOB_REPORT_LIMIT).map_err(output_fault)?,
            String::new(),
            None,
        )
    } else {
        let (stdout, stderr) = human(&document);
        (stdout, stderr, Some(document))
    };
    Ok(Printed {
        stdout,
        stderr,
        run_document,
        exit,
        signal: None,
    })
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
        printed.stderr = warnings.iter().map(crate::frame::render::text).collect();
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
            let rendered =
                serde_json::to_value(crate::frame::render::json(warning)).map_err(output_fault)?;
            if !entries.contains(&rendered) {
                entries.push(rendered);
            }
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
