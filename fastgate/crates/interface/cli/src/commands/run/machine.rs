//! Start the runner inside the same owned tree as the lease. Only the starter can publish its
//! final output, once the queue has confirmed the runner and all of its children have ended.

use super::super::{queue::project, resources::recovery};
use crate::frame::emit::{self, Printed};
use crate::frame::events::worker::{Channel, Tells};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::frame::{TargetJob, WorkerPlan, worker::BuildFolder};
use crate::runview::Picked;
use fastgate_run::placement::Placement;
pub(super) mod again;
mod allowance;
pub(super) mod builds;
mod ends;
pub(super) mod forecast;
mod growth;
pub(in crate::commands) use growth::WidthWatch;
mod idle;
mod jobs;
pub(super) mod last_round;
pub(super) mod look;
mod lost;
mod peaks;
#[cfg(test)]
mod retirement_tests;
mod starter;
pub(super) use starter::{Attempt, Grant, Turn};
use std::ops::ControlFlow::{Break, Continue};

use allowance::{allowance, shared_copies};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::process::room::Told;
use fastgate_queue::launch::{Role, StartWait};
use fastgate_queue::run_table::Place;
use fastgate_queue::{Ended, Lease, Queue};
use fastgate_run::contract::Filter;
use fastgate_run::machine::{Machine, Share, Tell};
use fastgate_run::session::graph::Graph;
use fastgate_run::verdict_cache::Answered;
use fastgate_schedule::run_table::Allowance;
use fastgate_schedule::{Ask, Cap, Class, Request};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{Loaded, RunKind};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub(super) fn verify_scope(
    lease: &Lease,
    (loaded, opened): (&Loaded, &project::Checkout),
    id: &ProjectId,
) -> Result<PathBuf, Failure> {
    let checkout = opened.folder(loaded)?;
    lease.verify_scope(id.as_str(), &checkout)?;
    Ok(checkout)
}

pub(super) fn unleased() -> Failure {
    fault("the runner could not verify its enclosing lease")
}

pub(super) struct Reserved {
    lease: Lease,
    /// The lease's slice and the worker's subtree inside it.
    slice: Option<(PathBuf, PathBuf)>,
    builds: BuildFolder,
    claimed: Option<fastgate_queue::builds::Cache>,
    /// The threads this process may use as it starts.
    width: u32,
    /// The highest thread width this process reached while growing.
    peak_width: std::sync::atomic::AtomicU32,
    allowance: Option<Allowance>,
    /// What the machine keeps free, for the threads the run takes while it runs.
    limits: fastgate_schedule::Limits,
    /// When the run of this worker began, where the grant is that of its gate.
    gate_run_began_ms: Option<u64>,
    /// Who hears of a start that waits for room, once someone shows the run.
    tells: OnceLock<Arc<Teller>>,
}

/// Hears what a start tells of its wait, from the thread that starts the command.
pub(super) type Teller = dyn Fn(Told<'_>) + Send + Sync;

/// Whether `lease` is a native gate's own grant.
fn is_gate(lease: &Lease) -> bool {
    lease.record().ticket.who.target == crate::commands::ladder::TARGET
}

/// Whether the work of `lease` is its own to size: that of the run `run_id`, or of any rung of a
/// gate. Another run inside an enclosing grant leaves that grant alone.
fn owns_grant(lease: &Lease, plan: Option<&crate::frame::WorkerPlan>, run_id: &str) -> bool {
    use crate::frame::WorkerPlan;
    match is_gate(lease) {
        true => matches!(plan, Some(WorkerPlan::Run { .. })),
        false => lease.run().as_str() == run_id,
    }
}

/// Whether `plan` lets a run borrow from the reserve on a lending machine: every standalone run
/// follows the machine setting, and a gate rung borrows only when `plan` allows it.
fn borrows_grant(lease: &Lease, plan: Option<&crate::frame::WorkerPlan>) -> bool {
    use crate::frame::WorkerPlan;
    !is_gate(lease) || matches!(plan, Some(WorkerPlan::Run { borrows: true, .. }))
}

/// The machine limits for live growth under `lease`: a gate rung with `borrows: false` grows
/// within the usual budget and borrows nothing from the reserve.
fn growth_limits(
    lease: &Lease,
    plan: Option<&crate::frame::WorkerPlan>,
    limits: fastgate_schedule::Limits,
) -> fastgate_schedule::Limits {
    limits.lending(limits.lends && borrows_grant(lease, plan))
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
    /// The share of the machine that the run holds.
    pub(super) fn lease(&self) -> &Lease {
        &self.lease
    }

    pub(super) fn new(
        lease: Lease,
        guard: fastgate_exec::process::guard::Guard,
        worker: bool,
        width: Option<u32>,
        limits: fastgate_schedule::Limits,
        gate_run_began_ms: Option<u64>,
    ) -> Result<Self, Failure> {
        use fastgate_exec::capabilities::{Asked, Declared, Enforcement, Kind, Probed, plan};
        let slice = worker_dirs(&lease)?;
        let held = match (&slice, lease.held_unit()?) {
            (Some(_), _) => Declared::lease(Kind::Systemd, Probed::Known(Enforcement::Kernel)),
            // The launcher's own unit holds what this host's backend declares.
            (None, true) => {
                let host = fastgate_exec::isolation::host::declared(false);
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
        let builds = BuildFolder::Disk("no Cargo build was placed".into());
        let allowance = worker.then(|| allowance(&lease, 0));
        let width = match width {
            Some(width) => width.min(lease.threads()),
            None if gate_run_began_ms.is_some() && is_gate(&lease) => {
                growth::stage_width(&lease, limits)?
            }
            None => lease.threads(),
        };
        Ok(Self {
            lease,
            slice,
            builds,
            claimed: None,
            width,
            peak_width: width.into(),
            allowance,
            limits,
            gate_run_began_ms,
            tells: OnceLock::new(),
        })
    }

    /// The threads this process may use as it starts.
    pub(super) fn width(&self) -> u32 {
        self.width
    }

    /// The highest thread width this process held while running.
    pub(super) fn peak_width(&self) -> u32 {
        self.peak_width.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The memory its builds and test processes share, for a worker.
    pub(super) fn allowance(&self) -> Option<Allowance> {
        self.allowance
    }

    /// Settles where this process's Cargo builds go: where its coordinator said, or in the RAM
    /// folder it claims itself for `targets`, whose bytes come out of the run's memory.
    pub(super) fn place_builds(
        &mut self,
        (job, plan): (Option<&TargetJob>, Option<&WorkerPlan>),
        home: &Path,
        loaded: (&Loaded, &project::Checkout),
        targets: &[String],
    ) {
        if let Some(job) = job {
            self.builds = job.builds.clone();
            self.allowance = self.allowance.map(|_| job.allowance);
            return;
        }
        let copies = shared_copies(&self.lease, loaded.0, targets);
        let disk = allowance(&self.lease, copies);
        self.allowance = self.allowance.map(|_| disk);
        let capacity = builds::Capacity::alone(disk, self.width);
        (self.builds, self.claimed) = builds::place(
            &self.lease,
            plan,
            home,
            loaded,
            targets,
            (capacity, self.limits),
        );
    }

    pub(super) fn build_cache(&self) -> Placement {
        placement(&self.builds)
    }

    pub(super) fn build_folder(&self) -> &BuildFolder {
        &self.builds
    }

    /// The RAM folder, when this process claimed it.
    pub(super) fn claimed_builds(&self) -> Option<&fastgate_queue::builds::Cache> {
        self.claimed.as_ref()
    }

    pub(super) fn register_scratch(&self, path: &Path) -> Result<(), Failure> {
        Ok(self.lease.register_scratch(path)?)
    }
}

/// The worker's build folder as a language [`Placement`].
pub(super) fn placement(folder: &BuildFolder) -> Placement {
    match folder.clone() {
        BuildFolder::Read(path, reason) => Placement::Read(path, reason),
        BuildFolder::Ram(path) => Placement::Ram(path),
        BuildFolder::Lane(lane) => Placement::Lane(lane),
        BuildFolder::Disk(why) => Placement::Disk(why),
    }
}

/// The worker's capture subtree as the unit its captures nest in.
pub(in crate::commands) fn worker_unit(
    lease: &Lease,
) -> Result<Option<fastgate_exec::isolation::Unit>, Failure> {
    Ok(worker_dirs(lease)?.and_then(|(root, dir)| lease_unit(lease, &root, dir)))
}

/// Whether a check may store its pass. A kill anywhere under the run's cap, an allocation
/// failure or unreadable counts rule it out. Reclaim alone leaves the pass valid.
pub(in crate::commands) fn cap_clear(lease: &Lease) -> Result<(), String> {
    let unread = |why: Box<Diagnostic>| {
        let why = why.cause;
        format!("the run's unit could not be read ({why}), so its pass is not stored")
    };
    if let Some(slice) = lease.enclosing_slice().map_err(unread)? {
        return slice_clear(&slice);
    }
    let held = lease.held_unit_handle().map_err(unread)?;
    let capped = held.filter(|_| kernel_cap(&fastgate_exec::isolation::host::declared(false)));
    held_clear(capped.as_ref())
}

/// How often the run of `lease` ran out of memory under its hard cap so far, where its host counts
/// that. The launcher reads the same count at the run's end, and one alone leaves no result.
fn cap_ooms(lease: &Lease) -> Option<u64> {
    let slice = lease.enclosing_slice().ok()??;
    let hits = fastgate_exec::isolation::slice_cap_hits(&slice).ok()?;
    Some(hits.oom)
}

/// Whether the hard memory cap of `capped`, a run unit its launcher holds for life, refused
/// nothing, from the unit's own counts. A unit with no kernel cap is clear.
fn held_clear(capped: Option<&fastgate_exec::isolation::handle::Handle>) -> Result<(), String> {
    capped.map_or(Ok(()), |unit| {
        fastgate_exec::isolation::held_cap_clear(unit)
            .map_err(|why| format!("{why}, so its pass is not stored"))
    })
}

fn slice_clear(slice: &Path) -> Result<(), String> {
    let hits = fastgate_exec::isolation::slice_cap_hits(slice).map_err(|why| {
        format!("the run's memory cap counts could not be read ({why}), so its pass is not stored")
    })?;
    // Reaching the cap alone (`max`) means the kernel reclaimed memory, such as the run's own file
    // cache, and nothing failed, so it keeps the pass; the run already warns that it reached it.
    if hits.failed() {
        return Err(format!(
            "the run ran out of memory under its hard memory cap (OOM count {}, {} OOM kills, {} max events), so its pass is not stored",
            hits.oom, hits.kills, hits.max
        ));
    }
    // A test can pass with a child the kernel or systemd-oomd killed, so a kill anywhere under the
    // run's unit keeps every pass of the run out of the store.
    let killed = fastgate_exec::isolation::slice_memory_kills(slice).map_err(|why| {
        format!("the run's memory kills could not be read ({why}), so its pass is not stored")
    })?;
    killed.map_or(Ok(()), |why| {
        Err(format!("{why}, so the run's pass is not stored"))
    })
}

/// `dir`, inside `lease`'s slice at `root`, as a unit with the limits read back from `root`, on a
/// host whose leases are slices.
pub(crate) fn lease_unit(
    lease: &Lease,
    root: &Path,
    dir: PathBuf,
) -> Option<fastgate_exec::isolation::Unit> {
    fastgate_exec::isolation::Unit::enclosing_lease_slice(
        dir,
        lease.slice_applied(root),
        lease.is_own_command(),
    )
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

struct ShareOf<'a> {
    of: &'a Reserved,
    lease_env: Vec<(String, String)>,
    unit: Option<fastgate_exec::isolation::Unit>,
}

/// The lease's variables for a share of `width` threads: the variables that say the lease's width,
/// and those that set a tool's own width, say `width` instead.
fn width_env(lease: &Lease, width: u32) -> Vec<(String, String)> {
    lease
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
        .collect()
}

impl Reserved {
    pub(super) fn tells(&self, teller: Arc<Teller>) {
        let _ = self.tells.set(teller);
    }

    pub(super) fn teller(&self) -> Option<Arc<Teller>> {
        self.tells.get().cloned()
    }
}

impl Machine for Reserved {
    fn reserve(&self) -> fastgate_diag::Result<Box<dyn Share + '_>> {
        Ok(Box::new(ShareOf {
            of: self,
            lease_env: width_env(&self.lease, self.width),
            unit: self
                .slice
                .clone()
                .and_then(|(root, dir)| lease_unit(&self.lease, &root, dir)),
        }))
    }
}

impl Share for ShareOf<'_> {
    fn granted_at_ms(&self) -> Option<u64> {
        let lease = &self.of.lease;
        // A containing command may have held its lease long before this run began.
        let own = !lease.is_explicit_share() && !is_gate(lease);
        let grant = own.then_some(lease.record().grant.at_ms);
        grant.or(self.of.gate_run_began_ms)
    }

    fn width(&self) -> u32 {
        self.of.width
    }

    fn allowance(&self) -> Option<Allowance> {
        self.of.allowance
    }

    fn lease_env(&self) -> &[(String, String)] {
        &self.lease_env
    }

    fn work_check(&self, tell: Tell) -> Option<fastgate_run::machine::WorkCheck> {
        let teller = self.of.teller();
        let tell = move |told: Told<'_>| {
            tell(told);
            if let Some(teller) = &teller {
                teller(told);
            }
        };
        Some(Arc::new(self.of.lease.work_check_telling(|| false, tell)))
    }

    fn unit(&self) -> Option<&fastgate_exec::isolation::Unit> {
        self.unit.as_ref()
    }

    fn staging_logs(&self) -> std::io::Result<Option<PathBuf>> {
        fastgate_queue::launch::staging_logs()
    }
}

pub(super) struct Work<'a> {
    pub loaded: &'a Loaded,
    pub project: &'a ProjectId,
    /// What is left to run: the selection without the targets in `answered`.
    pub picked: &'a Picked,
    /// Every selected target, as the command line and the config give them.
    pub selection: &'a [String],
    /// What the run's stored passes settled before it asked the queue; `None` before that look.
    pub answered: Option<&'a Answered>,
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
    /// The command's arguments, which say how its config is read again.
    pub args: Option<&'a clap::ArgMatches>,
    /// Which targets may reuse a verified pass, and the arguments the run's decisions reload its
    /// config with; `None` when the run reuses nothing.
    pub reuse: Option<&'a clap::ArgMatches>,
    /// Whether a pass no older than a day answers for a target that always runs.
    pub answers_always: bool,
    /// Whether the run is a read audit, which keeps no times and no learned memory, because
    /// what it ran under a wide watch is not an ordinary run.
    pub audit: bool,
}

impl<'a> Work<'a> {
    pub(super) fn stream(&self, home: &'a Home) -> super::Stream<'a> {
        super::Stream {
            loaded: self.loaded,
            home,
            project: self.project,
            run_id: self.run_id,
            picked: self.picked,
            filter: self.filter,
            log: self.args.and_then(super::log_flag),
        }
    }

    /// The command that runs `targets` to their end with this run's options and filter.
    pub(super) fn again(&self, targets: &[String]) -> String {
        let kept = |f| fastgate_run::session::kept_filter(&self.loaded.config, f);
        let filter = self.filter.map(kept);
        crate::runview::stopped::again(
            &crate::frame::folder::command(self.rerun),
            filter.as_ref(),
            targets,
        )
    }
}

impl Work<'_> {
    fn worker_args(
        &self,
        lease: &Lease,
        plan: &crate::frame::WorkerPlan,
        channel: Option<&fastgate_link::events::Endpoint>,
    ) -> std::io::Result<crate::frame::WorkerCommand> {
        match self.worker_command {
            Some(args) => crate::frame::worker_args_for(lease, plan, channel, args.iter().cloned()),
            None => {
                let mut replay =
                    crate::frame::strip_trace_args(crate::frame::handed::replay_args()).peekable();
                if replay.next_if(|word| word == "__run").is_some() {
                    let _ = replay.next();
                    if replay.next_if(|word| word == "__live").is_some() {
                        let _ = replay.next();
                    }
                }
                crate::frame::worker_args_for(lease, plan, channel, replay)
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

fn graph(work: &Work<'_>) -> Option<Graph<RunId>> {
    work.write_cap
        .is_none()
        .then(|| selected_graph(work).ok())
        .flatten()
}

/// Keep the reason for serial work so the starter can report it without selecting again.
fn selected_graph(work: &Work<'_>) -> Result<Graph<RunId>, Option<String>> {
    let graph = jobs::select(work).map_err(Some)?;
    // A coordinator gets time to clean up on interrupt, even for a single target.
    let recipes = &work.loaded.config.recipes;
    let cleanup = || {
        !recipes.blocks.is_empty()
            && recipes
                .needed(graph.nodes().map(|id| id.run_name()))
                .iter()
                .any(|name| !recipes.blocks[*name].cleanup.is_empty())
    };
    let coordinated = work.write_cap.is_none() && (graph.nodes().count() > 1 || cleanup());
    coordinated.then_some(graph).ok_or(None)
}

/// Select once, preserving any reason that must be reported for a serial run.
fn launch_graph(work: &Work<'_>, warnings: &mut Vec<Diagnostic>) -> Option<Graph<RunId>> {
    let reason = match selected_graph(work) {
        Ok(graph) => return Some(graph),
        Err(reason) => reason?,
    };
    let code = &fastgate_diag::codes::run::SERIAL_PARTS;
    warnings.push(Diagnostic::warning(code, reason));
    None
}

fn launch_role(work: &Work<'_>, graph: Option<Graph<RunId>>) -> Role {
    match work.write_cap {
        Some(bytes) => Role::WriteCapped(bytes),
        None if graph.is_some() => Role::Coordinator,
        None => Role::Command,
    }
}

pub(super) fn launch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    work: &Work<'_>,
    mut tracked: Option<Vec<String>>,
    turn: Turn,
) -> Result<Attempt, Failure> {
    if ctx.run_worker.is_some() {
        return Err(unleased());
    }
    let answered = work.look(home, queue, |files| {
        tracked.get_or_insert_with(|| files.tracked());
    });
    let outcome = match round(ctx, (home, queue), work, answered, tracked, turn)? {
        Break(again) => return Ok(Break(again)),
        Continue(outcome) => outcome,
    };
    if work.audit {
        return Ok(Continue(outcome));
    }
    let hooks = last_round::Hooks {
        always: |name: &str| fastgate_run::verdict_cache::always_runs(work.loaded, name),
        look: || work.look(home, queue, |_| {}),
        again: |answered| {
            let run_id = super::new_run_id(std::time::SystemTime::now());
            let work = Work {
                run_id: &run_id,
                ..*work
            };
            super::show_run(ctx, work.stream(home), true);
            round(ctx, (home, queue), &work, answered, None, Turn::Last)?
                .continue_value()
                .ok_or_else(unleased)
        },
        recheck: |left: &[String]| work.leaves_moved(home, left, super::Stands::Outside),
    };
    last_round::after(ctx, outcome, &work.picked.targets, hooks).map(Continue)
}

/// Runs what `answered`, the look of a moment ago, leaves of the picked targets.
fn round(
    ctx: &Ctx<'_>,
    (home, queue): (&Home, &Queue),
    work: &Work<'_>,
    mut answered: Answered,
    tracked: Option<Vec<String>>,
    turn: Turn,
) -> Result<Attempt, Failure> {
    work.carries(&mut answered);
    let mut warnings = super::run_warnings(
        ctx,
        work.checkout,
        work.loaded,
        work.picked,
        tracked.as_deref(),
    )?;
    drop(tracked);
    if let Turn::Repeat(raise) = &turn {
        warnings.push(raise.said("the run"));
    }
    let rust = super::other_rust::find(work.loaded, &work.picked.targets, &answered);
    warnings.extend(rust);
    let picked = look::left(work.picked, &answered);
    if picked.targets.is_empty() {
        // No worker will render the change set's own warnings.
        warnings.extend(work.picked.warnings.iter().cloned());
        return look::finished(ctx, home, work, &answered, warnings).map(Continue);
    }
    warnings.extend(answered.warnings.iter().cloned());
    // The run asks the queue once, for what its stored passes left.
    let work = &Work {
        picked: &picked,
        answered: Some(&answered),
        ..*work
    };
    starter::run(ctx, home, queue, work, warnings, turn)
}

pub(super) fn gate_launch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    lease: &Lease,
    (work, borrows, tells): (&Work<'_>, bool, Option<Tells<'_>>),
) -> Result<Outcome, Failure> {
    use fastgate_exec::process::capture::{ObservedExit, Session, Sink};
    use std::process::Command;

    let parent = worker_unit(lease)?;
    let capture = Session::under(parent.as_ref(), |path| {
        lease.register_scratch(path).map_err(|fault| fault.cause)
    })
    .map_err(jobs::capture_fault)?;
    let plan = crate::frame::WorkerPlan::Run {
        targets: work.selection.to_vec(),
        retryable: false,
        peaks_only: false,
        coordinator: Some(crate::frame::worker::Coordinator::current(RunId::new(
            work.run_id,
        )?)?),
        lane: None,
        borrows,
        answered: work.answered.cloned().unwrap_or_default(),
        seen: work.picked.seen.clone(),
    };
    let report =
        crate::frame::worker::Recipe::new(work.loaded, &queue.limits, &work.picked.rust_scopes)
            .bind(&plan)
            .and_then(|recipe| recipe.report(c"fastgate-gate-tests"))
            .map_err(output_fault)?
            .into_file();
    // The gate goes on without it.
    let mut channel = tells.and_then(|tells| {
        let (link, targets) = (fastgate_link::Link::host(), work.picked.targets.clone());
        let seen = move |seen| tells.send(seen);
        Channel::local(link, work.run_id, targets, None, seen, || {}).ok()
    });
    let worker = work
        .worker_args(lease, &plan, channel.as_ref().map(Channel::address))
        .map_err(output_fault)?;
    let mut command = Command::new(&worker.words[0]);
    command.args(&worker.words[1..]);
    let check = lease.work_check();
    let out = report.try_clone().map_err(output_fault)?;
    let timeout = fastgate_run::session::start_budget(&work.loaded.config, &work.picked.targets);
    let interrupt = fastgate_queue::launch::Interrupt::catch().map_err(output_fault)?;
    let sink = Sink::Report {
        file: out,
        seal: fastgate_link::report::SEAL,
    };
    let run = |read: &mut dyn FnMut(u32, u64)| {
        let mut birth = None;
        let mut look = |pid: Option<u32>| {
            let known = pid.and_then(|pid| {
                birth = birth.or_else(|| fastgate_link::birth_of(pid));
                Some((pid, birth?))
            });
            if let Some((pid, birth)) = known {
                read(pid, birth);
            }
            interrupt.requested()
        };
        capture.run_redirected_observed(&command, timeout, sink, &check, &mut look)
    };
    let result = match &mut channel {
        Some(channel) => channel.follow(run),
        None => run(&mut |_, _| {}),
    };
    let result = result.exit;
    // However the worker ended. A queue that cannot be told now starts no later rung either.
    let _ = lease.end_loans(queue);
    let mut warnings = Vec::new();
    if !matches!(result, Ok(ObservedExit::Exited(Some(0)))) {
        let lease = (lease, super::Stands::Inside);
        warnings = work.settle_open_ends(home, lease, interrupt.requested());
    }
    let exit = match result.map_err(jobs::capture_fault)? {
        ObservedExit::Exited(Some(exit)) => u8::try_from(exit).map_err(output_fault)?,
        ObservedExit::Exited(None) if interrupt.requested() => 130,
        ObservedExit::Exited(None) => return Err(fault("the run's test worker supplied no exit")),
        ObservedExit::Stopped => 130,
    };
    let (outcome, timing) = match settled_run(ctx, report, exit, Default::default(), None) {
        Ok(settled) => {
            work.keep_ends(home, &settled.ends);
            (settled.outcome, settled.timings)
        }
        Err(_) if exit == 130 => (interrupted_outcome(ctx, &[]), None),
        Err(fault) => return Err(fault),
    };
    let outcome = outcome.diagnostics(warnings);
    keep_timings(ctx, home, work, &outcome, timing.into_iter().collect());
    Ok(outcome)
}

/// Hands the times of the run that ended with `outcome` on to the end of its command.
fn keep_timings(
    ctx: &Ctx<'_>,
    home: &Home,
    work: &Work<'_>,
    outcome: &Outcome,
    rows: Vec<crate::runview::record::Pending>,
) {
    let Some(times) = ctx.gate_times else {
        crate::runview::record::defer(ctx.live, home, work.project, work.loaded, rows);
        return;
    };
    // The end of this run judges them, not that of the gate, which other rungs decide too.
    let exit = outcome.exit_code(true);
    fastgate_base::sync::lock(times).extend(rows.into_iter().map(|row| row.after(exit)));
}

pub(in crate::commands) fn selected_leaves<'a>(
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

/// The most threads that `targets` can use beside each other. A command that names none uses one.
pub(super) fn width(loaded: &Loaded, targets: &[String]) -> u32 {
    let leaves = selected_leaves(&loaded.config, targets);
    leaves.fold(0, |all, (_, kind)| {
        all.saturating_add(fastgate_run::width::leaf_width(kind))
    })
}

/// A lone suite starts without a coordinator, so ask only for threads its tests can use.
pub(super) fn serial_width(home: &Home, work: &Work<'_>, ask: &mut Ask) {
    let targets = &work.picked.targets;
    let mut leaves = selected_leaves(&work.loaded.config, targets);
    if !targets.is_empty() && leaves.all(|(_, kind)| kind.one_thread()) {
        ask.threads_max = ask.threads_max.min(ask.threads_min.max(1));
    }
    let [name] = targets.as_slice() else { return };
    let kind = &work.loaded.config.runs[name].kind;
    if matches!(kind, RunKind::Parts(_)) || !kind.bounded_by_cases() {
        return;
    }
    let target = std::collections::BTreeMap::from([(name.as_str(), false)]);
    let counts = work.counts(home, target);
    let Some(cases) = counts.cases(name) else {
        return;
    };
    let mut useful = fastgate_run::width::useful_width(kind, Some(cases));
    // A new test file may need a second process even if the last full run had just one test.
    if work.filter.is_none() {
        useful = useful.max(2);
    }
    ask.threads_max = ask.threads_max.min(useful.max(ask.threads_min).max(1));
    if let Some(growth) = &mut ask.grow
        && let Some(first) = &mut growth.first_threads
    {
        *first = (*first).min(ask.threads_max);
    }
}

pub(super) fn is_rust(kind: &RunKind) -> bool {
    matches!(kind, RunKind::Rust(_))
}

pub(super) fn request(queue: &Queue, work: &Work<'_>) -> Result<Request, Failure> {
    let project = work.project.as_str().to_owned();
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
            fastgate_workspace::config::RunKind::Suite(ref suite) => {
                target.push(':');
                target.push_str(suite.tool.name());
            }
            _ => {}
        }
    }
    let mut request = Request {
        run: RunId::new(work.run_id)?,
        project,
        target,
        worktree: work.checkout.folder(work.loaded)?,
        class,
        ask: Ask::resources(u32::MAX, 0),
        cap: Cap::default(),
        expected_ms: None,
        pace: None,
        builds: None,
        checkout_cap: Cap::default(),
    };
    // A reserve that leaves nothing starts nothing, whatever the run asks for.
    let machine = queue.machine()?;
    queue.limits.budget(&machine).map_err(queue_fault)?;
    queue.size_first(&mut request)?;
    Ok(request)
}

enum Supervised {
    /// The run's end, whether it was interrupted, and why its private servers could not retire.
    Ended(Box<fastgate_queue::Finished>, bool, Vec<Diagnostic>),
    Interrupted(Box<Diagnostic>),
}

fn supervised(
    ctx: &Ctx<'_>,
    lease: &mut Lease,
    output: &File,
    (home, work): (&Home, &Work<'_>),
    (plan, role): (&crate::frame::WorkerPlan, Role),
    interrupt: &fastgate_queue::launch::Interrupt,
    peaks: &mut [Option<u64>],
) -> Result<Supervised, Failure> {
    let channel = Channel::new(
        ctx.live,
        lease.run().as_str(),
        work.picked.targets.clone(),
        None,
    );
    let leaves = matches!(role, Role::Coordinator)
        .then(|| std::sync::Arc::new(std::sync::Mutex::new(peaks::Samples::default())));
    let channel = if let Some(samples) = leaves.clone() {
        channel
            .or_else(|| {
                Channel::local(
                    fastgate_link::Link::host(),
                    work.run_id,
                    work.picked.targets.clone(),
                    None,
                    |_| {},
                    || {},
                )
                .ok()
            })
            .map(|channel| {
                channel.with_peaks(move |leaf| {
                    fastgate_base::sync::lock(&samples).observe(
                        &leaf.target,
                        leaf.run.as_str(),
                        leaf.peak,
                        leaf.worker.and_then(|(pid, tick)| {
                            fastgate_queue::machine::worker_slice(pid, tick)
                        }),
                    );
                })
            })
    } else {
        channel
    };
    let worker = work
        .worker_args(lease, plan, channel.as_ref().map(Channel::address))
        .map_err(output_fault)?;
    let out = output.try_clone().map_err(output_fault)?;
    let timeout = fastgate_run::session::start_budget(&work.loaded.config, &work.picked.targets);
    let finished = lease.run_to_end(
        &worker.words,
        StartWait::For(timeout),
        (role, interrupt),
        |cmd| {
            cmd.stdout(out);
            if ctx.json {
                cmd.stderr(std::process::Stdio::null());
            }
        },
        |started| {
            if let Some(channel) = channel {
                channel.observe(started);
            }
            |slice: &Path| {
                sample_peaks(
                    slice,
                    work,
                    peaks,
                    leaves.as_deref().map(fastgate_base::sync::lock).as_deref(),
                )
            }
        },
    );
    if let Some(leaves) = leaves {
        let samples = fastgate_base::sync::lock(&leaves);
        for (name, peak) in work.picked.targets.iter().zip(peaks) {
            *peak = (*peak).max(samples.peak(name)).filter(|bytes| *bytes > 0);
        }
    }
    // The worker's end is read before its servers retire, so an interrupt during a slow cleanup
    // cannot make its finished report read as interrupted.
    let interrupted = interrupt.requested();
    let stopped = interrupted || matches!(&finished, Ok(Some(end)) if end.stopped_at_cap());
    let place = (home, work.project, work.loaded);
    let cleanup = match recovery::finish(lease, place, stopped) {
        Ok(()) => Vec::new(),
        // A run that started keeps its report, and the failure is added beside its verdicts.
        Err(failure) if started(&finished) => failure.0,
        Err(failure) => return Err(recovery::with_launch_error(&finished, failure)),
    };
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
                let mut failure = fault("the launcher did not acknowledge its write cap");
                failure.0.extend(cleanup);
                return Err(failure);
            }
            Ok(Supervised::Ended(Box::new(finished), interrupted, cleanup))
        }
    }
}

pub(in crate::commands) fn sweep_after_worker(
    finished: &fastgate_queue::Finished,
    warnings: &mut Vec<Diagnostic>,
) {
    // A cancelled runner can be killed before its scratch owners drop.
    if matches!(
        finished.ended,
        Ended::Retired(_) | Ended::Cancelled(Some(_))
    ) {
        let _retire = fastgate_base::trace::span("scope_retire");
        fastgate_exec::scratch::Scratch::sweep_only(warnings);
    }
}

impl Supervised {
    /// Whether the run's worker ended by itself and reported a green run.
    fn green(&self) -> bool {
        matches!(self, Self::Ended(finished, ..)
            if matches!(&finished.ended, Ended::Exited(status) if status.success()))
    }
}

fn started(finished: &fastgate_diag::Result<Option<fastgate_queue::Finished>>) -> bool {
    matches!(finished, Ok(Some(f)) if !matches!(f.ended, Ended::Cancelled(None) | Ended::NotRun(_)))
}

fn sample_peaks(
    slice: &Path,
    work: &Work<'_>,
    peaks: &mut [Option<u64>],
    leaves: Option<&peaks::Samples>,
) {
    for (index, (name, peak)) in work.picked.targets.iter().zip(peaks).enumerate() {
        use fastgate_workspace::config::RunKind;
        let parts = match work.loaded.config.runs.get(name).map(|run| &run.kind) {
            Some(RunKind::Parts(parts)) => parts.len(),
            _ => 0,
        };
        let read = |slice: &Path, run: &str, index| {
            fastgate_exec::isolation::leased_target_peak(slice, run, index, parts)
        };
        let reading = match leaves {
            Some(samples) => samples
                .running(name)
                .filter(|(_, dir)| dir.starts_with(slice))
                .filter_map(|(run, dir)| read(dir, run, 0))
                .max(),
            None => read(slice, work.run_id, index),
        };
        // A newly created slice may still be empty at its last readable sample.
        *peak = (*peak).max(reading.filter(|bytes| *bytes > 0));
    }
}

/// A finished run's outcome, with what its report proves for the stores.
struct Settled {
    outcome: Outcome,
    timings: Option<crate::runview::record::Pending>,
    judged: Option<forecast::Judged>,
    ends: ends::Ends,
}

impl Settled {
    fn unproved(outcome: Outcome) -> Self {
        Self {
            outcome,
            timings: None,
            judged: None,
            ends: ends::Ends::new(),
        }
    }
}

/// A run's outcome from its worker's report. A cleanup that failed after the worker stays in the
/// outcome on every path, also when the report itself cannot be read.
fn finish<'a>(
    ctx: &Ctx<'_>,
    file: File,
    ended: (&fastgate_queue::Finished, bool, Vec<Diagnostic>),
    warnings: Vec<Diagnostic>,
    peaks: impl Iterator<Item = (&'a String, Option<u64>)>,
    next_ask: Option<String>,
) -> Result<Settled, Failure> {
    let cleanup = ended.2.clone();
    settle_report(ctx, file, ended, warnings, peaks, next_ask).map_err(|mut failure| {
        failure.0.extend(cleanup);
        failure
    })
}

fn settle_report<'a>(
    ctx: &Ctx<'_>,
    file: File,
    (finished, interrupted, cleanup): (&fastgate_queue::Finished, bool, Vec<Diagnostic>),
    mut warnings: Vec<Diagnostic>,
    peaks: impl Iterator<Item = (&'a String, Option<u64>)>,
    next_ask: Option<String>,
) -> Result<Settled, Failure> {
    warnings.extend(finished.warnings(0));
    let exit = match &finished.ended {
        Ended::Retired(why) => {
            let mut d = Diagnostic::error(fastgate_queue::launch::retirement_code(why), why);
            if let Some(mode) = finished.write_cap {
                d.notes.push(format!("write cap: {mode}"));
            }
            for (target, peak) in peaks {
                let peak =
                    peak.map_or_else(|| "unmeasured".to_owned(), fastgate_base::format::bytes);
                d.notes.push(format!("check {target} peak {peak}"));
            }
            if let Some(usage) = &finished.temp {
                d.notes.push(usage.summary());
            }
            d.notes.extend(next_ask);
            let mut outcome = Outcome::new().field("tmpfs", &finished.temp);
            if let Some(mode) = finished.write_cap {
                outcome = outcome.field("write_cap", mode);
            }
            let outcome = outcome
                .diagnostics(warnings)
                .diagnostics(cleanup)
                .diagnostic(d);
            return Ok(Settled::unproved(outcome));
        }
        Ended::NotRun(why) => return Err(fault(why.as_str())),
        Ended::Cancelled(_) if interrupted => 130,
        Ended::Cancelled(_) => {
            return Err(Diagnostic::error(&code::CANCELLED, "the run was cancelled").into());
        }
        // A coordinator that does not catch the request yet ends by its signal.
        Ended::Exited(status) if interrupted && finished.left == 0 && status.code().is_none() => {
            130
        }
        Ended::Exited(status) if finished.left == 0 => status
            .code()
            .and_then(|c| u8::try_from(c).ok())
            .ok_or_else(|| fault(format!("the runner was stopped by {status}")))?,
        Ended::Exited(_) => return Err(fault("the runner left processes that had to be stopped")),
    };
    if exit != 130 && !interrupted {
        return settled_run(ctx, file, exit, (warnings, cleanup), Some(finished));
    }
    // An interrupted run reports the interrupt even when its partial report is refused.
    let both = (warnings.clone(), cleanup.clone());
    settled_run(ctx, file, 130, both, Some(finished)).or_else(|partial| {
        warnings.extend(cleanup);
        warnings.extend(partial.0);
        Ok(Settled::unproved(interrupted_outcome(ctx, &warnings)))
    })
}

/// What an interrupted run prints when it has no report of its own.
fn interrupted_outcome(ctx: &Ctx<'_>, warnings: &[Diagnostic]) -> Outcome {
    Outcome::supervised(emit::failed(ctx.json, &ctx.path[0], warnings, 130))
}

fn settled_run(
    ctx: &Ctx<'_>,
    file: File,
    exit: u8,
    (mut warnings, cleanup): (Vec<Diagnostic>, Vec<Diagnostic>),
    finished: Option<&fastgate_queue::Finished>,
) -> Result<Settled, Failure> {
    let _report = fastgate_base::trace::span("report");
    let (mut packet, _) = emit::read_job_packet(file).map_err(output_fault)?;
    fastgate_base::trace::merge_settled(std::mem::take(&mut packet.trace));
    if packet.document["exit_code"] != exit
        || packet.document["command"] != "run"
        || packet.document["ok"] != (exit == 0)
    {
        return Err(fault("the runner's final report contradicts its exit"));
    }
    // A cleanup that failed after the run keeps its verdicts, and a green run could not run in full.
    let exit = if cleanup.is_empty() || exit != 0 {
        exit
    } else {
        3
    };
    packet.document["exit_code"] = exit.into();
    packet.document["ok"] = (exit == 0).into();
    warnings.extend(cleanup);
    let judged = forecast::Judged::read(&packet.document, exit);
    let ends = ends::told(&packet.document, exit);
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
        let said = |own| crate::frame::repeated::covers(own, &rendered);
        if !diagnostics.iter().any(said) {
            diagnostics.push(rendered);
            packet
                .diagnostics
                .push_str(&crate::frame::render::text(warning));
        }
    }
    if let Some(usage) = finished.and_then(|f| f.temp.as_ref()) {
        packet.document["tmpfs"] = serde_json::to_value(usage).map_err(output_fault)?;
    }
    if let Some(mode) = finished.and_then(|f| f.write_cap) {
        packet.document["write_cap"] = serde_json::Value::from(mode);
    }
    let printed = if ctx.json {
        let stdout = emit::bounded_run_json(&mut packet.document, emit::JOB_REPORT_LIMIT)
            .map_err(output_fault)?;
        Printed::new(exit, stdout, String::new())
    } else {
        Printed {
            run_document: Some(packet.document),
            ..Printed::new(exit, String::new(), packet.diagnostics)
        }
    };
    Ok(Settled {
        outcome: Outcome::supervised(printed),
        timings,
        judged,
        ends,
    })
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

pub(in crate::commands) fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).into()
}

pub(super) fn output_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!(
        "the runner's final report could not be relayed: {why}"
    ))
}
