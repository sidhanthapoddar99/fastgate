//! The native Rust runner: let Cargo build, then run each selected libtest case in its own tree.

pub(crate) mod args;
mod cargo;
mod database;
mod docs;
mod early;
mod group;
mod harness;
mod held;
pub mod ids;
mod lock_wait;
mod native;
mod pool;
pub use pool::slots::{Lending, SpareSlots};
mod pretty;
pub(crate) mod shared;
mod test_profile;

use fastgate_base::fs::inspect::Identity;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::owned;
use fastgate_run::case::{CaseId, CaseResult, Reported};
use fastgate_run::contract::{
    BuiltBinary, Capabilities, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx,
    RunEnd, Runner, Schedule, ToolObservation,
};
use fastgate_run::database::Databases;
use fastgate_run::placement::Placement;
use fastgate_run::session::{Move, NativeStop, Phase};
use fastgate_workspace::config::RustTest;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub struct RustRunner<'a> {
    settings: &'a RustTest,
    schedule: Schedule<'a>,
    funding: Option<crate::jobs::Funding>,
    databases: Option<&'a dyn Databases>,
    builds: Option<&'a crate::builds::notes::Builds<'a>>,
}

impl<'a> RustRunner<'a> {
    pub fn new(settings: &'a RustTest) -> Self {
        Self {
            settings,
            schedule: Schedule::Full,
            funding: None,
            databases: None,
            builds: None,
        }
    }

    pub fn scheduled(mut self, schedule: Schedule<'a>) -> Self {
        self.schedule = schedule;
        self
    }

    /// How widely the run funds the target's builds beyond its own share.
    pub fn funded(mut self, funding: Option<crate::jobs::Funding>) -> Self {
        self.funding = funding;
        self
    }

    /// Who serves the target's test database.
    pub fn served(mut self, databases: Option<&'a dyn Databases>) -> Self {
        self.databases = databases;
        self
    }

    /// Where the run keeps its notes of the build folders it builds in.
    pub fn noted(mut self, builds: &'a crate::builds::notes::Builds<'a>) -> Self {
        self.builds = Some(builds);
        self
    }
}

/// A Cargo command line with the target's build placement applied.
fn placed(ctx: &RunCtx<'_>, args: Vec<String>) -> Vec<String> {
    match ctx.placement {
        Some(placement) => crate::builds::cargo_command(placement, args),
        None => args,
    }
}

/// Refuses to judge the code by a failed `build` that ran out of room in the RAM folder fastgate
/// chose for it.
fn had_room(
    ctx: &RunCtx<'_>,
    build: &fastgate_run::process::Captured,
) -> fastgate_diag::Result<()> {
    let full = |text: &Vec<u8>| String::from_utf8_lossy(text).contains("No space left on device");
    if matches!(ctx.placement, Some(Placement::Ram(_)))
        && [&build.stdout, &build.stderr].into_iter().any(full)
    {
        return Err(incomplete(
            ctx,
            "the RAM build folder ran out of room, so the failed build says nothing about the \
             code. Set `[ram] budget = \"0KiB\"` in the global config to build on disk",
        ));
    }
    Ok(())
}

/// Whether an ID names a built-in Rustdoc case.
pub fn is_doc(id: &CaseId) -> bool {
    docs::is_doc(id)
}

/// What the runner settled before it joined the run's pool.
struct Planned<'p> {
    metadata: &'p crate::metadata::runner::Metadata,
    automatic_docs: bool,
    doc_packages: &'p [DocPackage],
    /// The packages whose tests the target takes from its group's build, when it has a group.
    own: Option<BTreeSet<String>>,
    width: u32,
    deadline: Instant,
    profile_config: Option<&'p str>,
    incremental_env: Option<&'static str>,
    compiler: &'p std::sync::OnceLock<crate::toolchain::CompilerStamp>,
    /// The run's notes of its build folders, `None` when it keeps none.
    builds: Option<&'p crate::builds::notes::Builds<'p>>,
    /// What the target's group asked Cargo for, once that build finished.
    asked: std::sync::OnceLock<Asked>,
}

/// The packages and features of one Cargo call for a group.
struct Asked {
    packages: Vec<String>,
    features: Vec<String>,
    /// The folders of the packages that only other targets of the group are built from.
    others: BTreeSet<std::path::PathBuf>,
}

pub(super) struct DocPackage {
    pub spec: String,
    pub name: String,
    /// The folder of its manifest, as Cargo writes it.
    pub folder: std::path::PathBuf,
}

/// Runs this process as the rustdoc that Cargo started for a target's doctests, when it is one.
pub fn stand_in_for_rustdoc() -> Option<std::process::ExitCode> {
    docs::stand_in::dispatch()
}

impl Runner for RustRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
            filter: true,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        match self.run(ctx, filter, phase, sink) {
            Ok(executed) => executed,
            Err(why) => Executed::stopped(*why),
        }
    }
}

impl RustRunner<'_> {
    fn run(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<Executed> {
        let deadline = Instant::now()
            .checked_add(ctx.run.timeout)
            .ok_or_else(|| incomplete(ctx, "the Rust target deadline overflowed"))?;
        let width = fastgate_run::width::test_width(self.settings.threads, ctx.width);
        let metadata = {
            let _meta = fastgate_base::trace::target_span("metadata", ctx.target);
            cargo::metadata(ctx, &self.settings.build, deadline)?
        };
        let compiler_cell = std::sync::OnceLock::new();
        let (automatic_docs, doc_packages, profile_config) = {
            let _plan = fastgate_base::trace::target_span("build_plan", ctx.target);
            let automatic_docs = self.settings.runs_doctests()
                && !matches!(self.schedule, Schedule::Around(_))
                && !matches!(filter, Some(Filter::Case(id)) if !is_doc(id));
            let doc_packages = if automatic_docs {
                metadata.doc_packages(
                    ctx,
                    &self.settings.build,
                    self.settings.doc_only,
                    deadline,
                )?
            } else {
                Vec::new()
            };
            let profile = test_profile::prepare(
                ctx,
                &self.settings.build,
                &metadata,
                &compiler_cell,
                deadline,
            )?;
            (automatic_docs, doc_packages, profile)
        };
        let planned = Planned {
            metadata: &metadata,
            automatic_docs,
            doc_packages: &doc_packages,
            own: None,
            width,
            deadline,
            profile_config: profile_config.config_arg.as_deref(),
            incremental_env: profile_config.incremental_env,
            compiler: &compiler_cell,
            builds: self.builds,
            asked: std::sync::OnceLock::new(),
        };
        if self.settings.doc_only
            || automatic_docs && matches!(filter, Some(Filter::Case(id)) if is_doc(id))
        {
            let mut executed = result(Vec::new(), Vec::new(), Vec::new());
            let docs = {
                let _doctest = fastgate_base::trace::target_span("doctest", ctx.target);
                docs::run(
                    self.settings,
                    ctx,
                    &planned,
                    filter,
                    sink,
                    docs::Width {
                        own: width,
                        funded: None,
                    },
                    None,
                )
            };
            docs::append(ctx, &mut executed, docs);
            return Ok(executed);
        }
        // A pass that ran before on this target leaves the pool before this one joins it, so the
        // target never holds two widths of slots.
        ctx.afterwards.run(&|line| ctx.launcher.note(line));
        // Joined before the build, so the slots stay lent while another target builds for this one.
        // Threads that fund a group's build until the whole group ends are never lent, so such a
        // target keeps a pool of its own.
        let folder = match self.funding {
            Some(crate::jobs::Funding::Group(_)) => ctx.folder,
            _ => ctx.invocation_folder,
        };
        let member = pool::slots::Member::join(ctx.width, folder, deadline);
        let database = self.settings.database.as_deref();
        let database = database.map(|name| database::Database {
            name,
            by: self.databases,
            ctx,
            deadline,
            session: std::sync::OnceLock::new(),
        });
        let mut executed = self.native(
            ctx,
            filter,
            phase,
            sink,
            (&member, database.as_ref()),
            planned,
        );
        let closed = database.map(|database| database.close());
        if let Ok(executed) = &mut executed {
            executed.faults.extend(closed.unwrap_or_default());
        }
        // Lending the target's idle slots is the run's work, not the target's, so it waits until
        // the target's report is made.
        ctx.afterwards
            .defer(move |note| lend_until_unneeded(&member, note));
        executed
    }

    /// Whether the target runs a case its inventory lists.
    pub(super) fn allowed(&self, filter: Option<&Filter>, id: &CaseId) -> bool {
        match self.schedule {
            Schedule::Around(ids) => ids.contains(id),
            _ => filter.is_none_or(|filter| filter.matches(id)),
        }
    }

    /// Which listed cases the target runs and which it reports as skipped.
    fn choice<'f>(
        &'f self,
        filter: Option<&'f Filter>,
        left_out: &'f [CaseId],
    ) -> harness::Choice<'f> {
        let configured_filter = if filter.is_none() && !matches!(self.schedule, Schedule::Around(_))
        {
            self.settings.filter.as_deref()
        } else {
            None
        };
        harness::Choice {
            mode: self.settings.run_ignored,
            prefixes: &self.settings.case_prefixes,
            configured_filter,
            filter,
            left_out,
        }
    }

    fn run_cases(
        &self,
        pool: &pool::Pool<'_, '_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
        width: u32,
        inventory: harness::Inventory,
    ) -> Executed {
        let jobs = inventory
            .cases
            .iter()
            .filter(|case| self.allowed(filter, &case.id))
            .cloned()
            .collect();
        let run = pool::execute(pool, jobs, width, sink);
        self.settle(run, filter, phase, inventory)
    }

    /// The target's result from its pool's run: the fail-fast stop, the cases left unrun and the
    /// skipped ones.
    fn settle(
        &self,
        mut run: pool::Run,
        filter: Option<&Filter>,
        phase: &mut Phase,
        inventory: harness::Inventory,
    ) -> Executed {
        let allowed = |id: &CaseId| self.allowed(filter, id);
        let fail_fast = matches!(self.schedule, Schedule::FailFast);
        let lost = run
            .rows
            .iter()
            .any(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut));
        let mut ids: Vec<_> = inventory.cases.iter().map(|case| case.id.clone()).collect();
        if let Some(first) = run.first_failure.take() {
            phase.advance(Move::Failure);
            phase.advance(Move::Drained);
            let seen: BTreeSet<_> = run.rows.iter().map(|row| &row.id).collect();
            let remaining = if run.faults.is_empty() {
                let (ran, remaining) = ids.into_iter().partition(|id| seen.contains(id));
                ids = ran;
                Some(remaining)
            } else {
                None
            };
            phase.advance(Move::Reconciled(NativeStop {
                first: Some(first),
                remaining,
                went_on: false,
            }));
        } else if matches!(self.schedule, Schedule::Around(_)) {
            ids.retain(|id| allowed(id));
        }
        if fail_fast && lost && matches!(phase, Phase::Running) {
            // A failed row with an accompanying fault cannot identify unrun work reliably.
            phase.advance(Move::Failure);
            phase.advance(Move::Drained);
            phase.advance(Move::Reconciled(NativeStop {
                first: None,
                remaining: None,
                went_on: false,
            }));
        }
        if !matches!(self.schedule, Schedule::Around(_)) {
            run.rows.extend(inventory.skipped);
        }
        result(ids, run.rows, run.faults)
    }
}

/// Lends the target's slots while another target of the run wants one, then leaves the pool
/// once every lent slot is back.
fn lend_until_unneeded(member: &pool::slots::Member, note: &dyn Fn(&str)) {
    let lingered = member.linger(|| owned::stopping() || owned::launches_blocked());
    if !lingered.is_zero() {
        note(&format!(
            "native pool: lent this target's slots to the run's other targets for {:.6}s",
            lingered.as_secs_f64()
        ));
    }
    if !member.leave() {
        note("native pool: a lent slot was still in use at the target's deadline");
    }
}

/// A test executable as its build left it. An identity that cannot be read is `None`, so whoever
/// compares it later knows the file was never pinned.
fn pinned(binary: &cargo::Binary) -> BuiltBinary {
    let path = std::path::PathBuf::from(&binary.executable);
    let identity = Identity::of_plain_file(&path);
    BuiltBinary {
        id: binary.id.clone(),
        path,
        identity,
    }
}

fn tool() -> ToolObservation {
    ToolObservation::Read("fastgate rust".into())
}

fn unbuilt(why: Diagnostic) -> Executed {
    Executed {
        tool: tool(),
        ..Executed::new(Listing::Unbuilt(why), None, Vec::new())
    }
}

fn result(ids: Vec<CaseId>, rows: Vec<CaseResult>, faults: Vec<Diagnostic>) -> Executed {
    let failed = rows
        .iter()
        .any(|r| matches!(r.reported, Reported::Failed | Reported::TimedOut));
    let no_cases = rows.iter().all(|r| r.reported == Reported::Skipped);
    let end = RunEnd {
        exit: Some(if failed { 101 } else { 0 }),
        killed: false,
        report: Report::Read(rows),
        crashed: false,
        no_cases,
    };
    Executed {
        tool: tool(),
        ..Executed::new(Listing::Cases(ids), Some(end), faults)
    }
}

fn remaining(ctx: &RunCtx<'_>, deadline: Instant) -> fastgate_diag::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or_else(|| {
            Diagnostic::error(
                &code::INTERRUPTED,
                format!(
                    "target `{}`: the Rust target reached its time cap",
                    ctx.target
                ),
            )
            .boxed()
        })
}

fn incomplete(ctx: &RunCtx<'_>, why: impl std::fmt::Display) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::NOT_RUN,
        ctx.launcher
            .redact(&format!("target `{}`: {why}", ctx.target)),
    )
    .boxed()
}
