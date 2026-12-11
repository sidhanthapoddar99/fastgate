//! The native Rust runner: let Cargo build, then run each selected libtest case in its own tree.

mod args;
mod cargo;
mod docs;
mod group;
mod harness;
pub mod ids;
mod lock_wait;
mod pool;
mod pretty;
mod shared;

use fastgate_base::fs::inspect::Identity;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::case::{CaseId, CaseResult, Reported};
use fastgate_run::contract::{
    BuiltBinary, Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, Report, ResultSink,
    RunCtx, RunEnd, Runner, Schedule, ToolObservation,
};
use fastgate_run::session::{Move, NativeStop, Phase};
use fastgate_workspace::config::RustTest;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub struct RustRunner<'a> {
    settings: &'a RustTest,
    schedule: Schedule<'a>,
}

impl<'a> RustRunner<'a> {
    pub fn new(settings: &'a RustTest) -> Self {
        Self {
            settings,
            schedule: Schedule::Full,
        }
    }

    pub fn scheduled(mut self, schedule: Schedule<'a>) -> Self {
        self.schedule = schedule;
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

/// Whether an ID names a built-in Rustdoc case.
pub fn is_doc(id: &CaseId) -> bool {
    docs::is_doc(id)
}

pub(super) struct DocPackage {
    pub spec: String,
    pub name: String,
    pub has_doctests: bool,
}

impl Runner for RustRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
            per_case_timeout: true,
            database: DatabaseMode::Wrapper,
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
        let metadata = cargo::metadata(ctx, &self.settings.build, deadline)?;
        let automatic_docs = (self.settings.doc_only || self.settings.build.targets.is_default())
            && !matches!(self.schedule, Schedule::Around(_))
            && !matches!(filter, Some(Filter::Case(id)) if !is_doc(id));
        let doc_packages = if automatic_docs {
            metadata.doc_packages(ctx, &self.settings.build, self.settings.doc_only, deadline)?
        } else {
            Vec::new()
        };
        if self.settings.doc_only
            || automatic_docs && matches!(filter, Some(Filter::Case(id)) if is_doc(id))
        {
            let mut executed = result(Vec::new(), Vec::new(), Vec::new());
            let docs = docs::run(
                self.settings,
                ctx,
                &doc_packages,
                filter,
                sink,
                width,
                deadline,
            );
            docs::append(ctx, &mut executed, docs);
            return Ok(executed);
        }
        let (built, features) = cargo::build(ctx, &self.settings.build, &metadata, deadline)?;
        let mut binaries = match built {
            cargo::Build::Ready(binaries) => binaries,
            cargo::Build::Failed(why) => return Ok(unbuilt(why, features)),
        };
        let tested: Vec<_> = binaries.iter().map(pinned).collect();
        let case_width = width;
        for binary in &mut binaries {
            binary
                .env
                .push(("RUST_TEST_THREADS".into(), case_width.to_string()));
        }
        let config_filter = if filter.is_none() && !matches!(self.schedule, Schedule::Around(_)) {
            self.settings.filter.as_deref()
        } else {
            None
        };
        ctx.launcher.authorize_native_cases(deadline)?;
        let inventory = harness::discover(
            ctx,
            &binaries,
            self.settings.run_ignored,
            config_filter,
            filter,
            case_width,
            deadline,
        )?;
        let mut native = self.run_cases(ctx, filter, phase, sink, case_width, deadline, inventory);
        native.build_mode = Some(features);
        native.binaries = tested;
        if automatic_docs
            && native.faults.is_empty()
            && matches!(phase, Phase::Running)
            && !doc_packages.is_empty()
        {
            let docs = docs::run(
                self.settings,
                ctx,
                &doc_packages,
                filter,
                sink,
                width,
                deadline,
            );
            docs::append(ctx, &mut native, docs);
        }
        Ok(native)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_cases(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
        width: u32,
        deadline: Instant,
        inventory: harness::Inventory<'_>,
    ) -> Executed {
        let allowed = |id: &CaseId| match self.schedule {
            Schedule::Around(ids) => ids.contains(id),
            _ => filter.is_none_or(|filter| filter.matches(id)),
        };
        let jobs = inventory
            .cases
            .iter()
            .filter(|case| allowed(&case.id))
            .collect();
        let fail_fast = matches!(self.schedule, Schedule::FailFast);
        let mut run = pool::execute(
            ctx,
            jobs,
            width,
            deadline,
            fail_fast,
            &self.settings.case_wrap,
            sink,
        );
        let lost = run
            .rows
            .iter()
            .any(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut));
        let mut ids: Vec<_> = inventory.cases.into_iter().map(|case| case.id).collect();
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
            }));
        } else if matches!(self.schedule, Schedule::Around(_)) {
            ids.retain(allowed);
        }
        if fail_fast && lost && matches!(phase, Phase::Running) {
            // A failed row with an accompanying fault cannot identify unrun work reliably.
            phase.advance(Move::Failure);
            phase.advance(Move::Drained);
            phase.advance(Move::Reconciled(NativeStop {
                first: None,
                remaining: None,
            }));
        }
        if !matches!(self.schedule, Schedule::Around(_)) {
            run.rows.extend(inventory.skipped);
        }
        result(ids, run.rows, run.faults)
    }
}

/// A test executable as its build left it. An identity that cannot be read is `None`, so whoever
/// compares it later knows the file was never pinned.
fn pinned(binary: &cargo::Binary) -> BuiltBinary {
    let path = std::path::PathBuf::from(&binary.executable);
    let identity = std::fs::symlink_metadata(&path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .and_then(|meta| Identity::from_path(&path, &meta).ok());
    BuiltBinary {
        id: binary.id.clone(),
        path,
        identity,
    }
}

fn tool() -> ToolObservation {
    ToolObservation::Read("fastgate rust".into())
}

fn unbuilt(why: Diagnostic, features: &'static str) -> Executed {
    Executed {
        inventory: Listing::Unbuilt(why),
        end: None,
        faults: Vec::new(),
        tool: tool(),

        warnings: Vec::new(),
        build_mode: Some(features),
        binaries: Vec::new(),
    }
}

fn result(ids: Vec<CaseId>, rows: Vec<CaseResult>, faults: Vec<Diagnostic>) -> Executed {
    let failed = rows
        .iter()
        .any(|r| matches!(r.reported, Reported::Failed | Reported::TimedOut));
    let no_cases = rows.iter().all(|r| r.reported == Reported::Skipped);
    Executed {
        inventory: Listing::Cases(ids),
        end: Some(RunEnd {
            exit: Some(if failed { 101 } else { 0 }),
            killed: false,
            report: Report::Read(rows),
            crashed: false,
            no_cases,
        }),
        faults,
        tool: tool(),

        warnings: Vec::new(),
        build_mode: None,
        binaries: Vec::new(),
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
