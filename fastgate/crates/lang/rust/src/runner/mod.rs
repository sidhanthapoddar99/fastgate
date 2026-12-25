//! The native Rust runner: let Cargo build, then run each selected libtest case in its own tree.

pub(crate) mod args;
mod cargo;
mod docs;
mod group;
pub(crate) use group::tests_from;
mod harness;
mod held;
pub mod ids;
mod lock_wait;
pub(crate) use lock_wait::blocked;
mod native;
mod part;
mod pool;
mod pretty;
pub(crate) mod shared;
pub(crate) mod test_profile;

use crate::builds::turn::Turns;
use fastgate_base::fs::inspect::Identity;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::case::{CaseId, CaseResult, Reported};
use fastgate_run::contract::{
    BuiltBinary, Capabilities, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx,
    RunEnd, Runner, Schedule, ToolObservation,
};
use fastgate_run::database::{Databases, TargetDatabase};
use fastgate_run::placement::Placement;
use fastgate_run::process::clock;
use fastgate_run::session::{Move, NativeStop, Phase};
use fastgate_workspace::config::RustTest;
use std::collections::BTreeSet;
use std::path::Path;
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
            "the build folder in memory ran out of room, so the failed build says nothing about \
             the code. Write `ram: { budget: 0KiB }` in `~/.fastgate/fastgate.yaml` to build on \
             disk",
        ));
    }
    Ok(())
}

/// Whether an ID names a built-in Rustdoc case.
pub fn is_doc(id: &CaseId) -> bool {
    docs::is_doc(id)
}

/// Whether the doctests of its packages belong to what `filter` asks of a target: they do unless it
/// has none or the filter names a case that is no doctest.
pub fn asks_doctests(settings: &RustTest, filter: Option<&Filter>) -> bool {
    settings.runs_doctests() && !matches!(filter, Some(Filter::Case(id)) if !is_doc(id))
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

    /// A filter takes the place of the target's own, which kept some of its cases out of the whole
    /// run and out of its names.
    fn recalls(&self, _: (&Path, &str), filter: &Filter, case: &CaseId, _: bool) -> Option<bool> {
        let named = self.settings.filter.is_none();
        let asked = || (!is_doc(case) || docs::takes(filter)).then(|| filter.matches(case));
        named.then(asked).flatten()
    }
}

/// How many cases a target runs at once, and how many it may reach while cores of the run are idle.
/// `granted` is its own width and, when its run keeps a table of what runs at once, the width that
/// the run funds. Such a run can gain threads and memory while the target runs, so only the target
/// itself bounds it there: `places` are the copies of its private services, and a target that is not
/// `parallel` runs one case however much is idle.
fn case_widths(parallel: bool, granted: (u32, Option<u32>), places: u32) -> (u32, u32) {
    let within = |threads| fastgate_run::width::test_width(parallel, threads).min(places);
    let (own, funded) = granted;
    let most = funded.map_or(own, |_| u32::MAX);
    (within(funded.unwrap_or(own)), within(most))
}

#[cfg(test)]
#[test]
fn only_the_target_itself_bounds_its_cases_while_cores_are_idle() {
    let all = u32::MAX;
    assert_eq!(case_widths(true, (4, Some(8)), all), (8, all));
    assert_eq!(case_widths(true, (4, None), all), (4, 4));
    assert_eq!(case_widths(true, (4, Some(8)), 2), (2, 2));
    for funded in [None, Some(8)] {
        assert_eq!(case_widths(false, (4, funded), all), (1, 1), "{funded:?}");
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
        let deadline = clock::now()
            .checked_add(ctx.run.timeout)
            .ok_or_else(|| incomplete(ctx, "the Rust target deadline overflowed"))?;
        let found = self.run_until(ctx, filter, phase, sink, deadline)?;
        let Some(whole) = part::whole_instead(ctx, self.settings, &found) else {
            return Ok(found);
        };
        let runner = RustRunner {
            settings: &whole,
            schedule: self.schedule,
            funding: self.funding.clone(),
            databases: self.databases,
            builds: self.builds,
        };
        runner.run_until(ctx, filter, phase, sink, deadline)
    }

    fn run_until(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
        deadline: Instant,
    ) -> fastgate_diag::Result<Executed> {
        let funded = self.funding.as_ref().filter(|f| f.allowance.is_some());
        let (width, most) = case_widths(
            self.settings.parallel,
            (ctx.width, funded.map(|funding| funding.width)),
            ctx.resource_case_limit(),
        );
        let metadata = {
            let _meta = fastgate_base::trace::target_span("metadata", ctx.target);
            cargo::metadata(ctx, &self.settings.build, deadline)?
        };
        let compiler_cell = std::sync::OnceLock::new();
        let (automatic_docs, doc_packages, profile_config) = {
            let _plan = fastgate_base::trace::target_span("build_plan", ctx.target);
            let automatic_docs = asks_doctests(self.settings, filter)
                && !matches!(self.schedule, Schedule::Around(_));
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
            let docs = self.doctest_pass(ctx, filter, sink, &planned, width, None);
            docs::append(ctx, &mut executed, docs);
            return Ok(executed);
        }
        let member = self.member(ctx, most, deadline)?;
        let database = TargetDatabase::of(ctx, self.databases, move || clock::real(deadline));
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
        executed
    }

    /// The target's place among the run's targets, with at most `most` launches at once.
    fn member(
        &self,
        ctx: &RunCtx<'_>,
        most: u32,
        deadline: Instant,
    ) -> fastgate_diag::Result<pool::slots::Member> {
        let open = |funding: &crate::jobs::Funding| {
            let (allowance, slots) = (funding.allowance?, funding.width);
            let turns = Turns::open(shared::turn::place(ctx), allowance, slots);
            Some(turns.map(|turns| (turns, (funding.member.clone(), funding.place))))
        };
        let run = self.funding.as_ref().and_then(open).transpose();
        let run = run.map_err(|why| incomplete(ctx, why))?;
        Ok(pool::slots::Member::new(most, run, deadline))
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
            names: &self.settings.names,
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
        inventory: harness::Inventory,
    ) -> Executed {
        let jobs = inventory
            .cases
            .iter()
            .filter(|case| self.allowed(filter, &case.id))
            .cloned()
            .collect();
        let run = pool::execute(pool, jobs, sink);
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
        Executed {
            warnings: run.warnings,
            ..result(ids, run.rows, run.faults)
        }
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
        .checked_duration_since(clock::now())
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
