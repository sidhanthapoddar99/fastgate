//! A target's tests as a member of the run's pool: Cargo builds them, every built binary is listed,
//! and the cases run as the run has slots for them. No case of the target starts before its build
//! ended, because a case may call Cargo itself and would then wait for that build's lock.

use super::{Planned, RustRunner, cargo, docs, harness, pool, unbuilt};
use fastgate_run::contract::{Executed, Filter, Listing, ResultSink, RunCtx, Schedule};
use fastgate_run::session::Phase;
use std::sync::Arc;

impl RustRunner<'_> {
    /// Builds, lists and runs the target's cases, then its doctests, as a member of the run's pool.
    pub(super) fn native(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
        member: &pool::slots::Member,
        mut planned: Planned<'_>,
    ) -> fastgate_diag::Result<Executed> {
        let (metadata, deadline) = (planned.metadata, planned.deadline);
        if self.settings.build.group.is_some() {
            let picked = metadata.picked(ctx, &self.settings.build, deadline)?;
            planned.own = Some(picked.into_keys().cloned().collect());
        }
        let planned = &planned;
        let libdir = cargo::runtime_libdir(ctx, deadline)?;
        let runtime = cargo::runtime(ctx, planned)?;
        let (build, funding) = (&self.settings.build, self.funding.as_ref());
        sink.building(true);
        let compiled = cargo::build(ctx, build, planned, &libdir, funding);
        sink.building(false);
        let cargo::BuiltTarget { build, mut built } = compiled?;
        let (binaries, cold) = match build {
            cargo::Build::Ready { binaries, cold } => (binaries, cold),
            cargo::Build::Failed(why) => {
                let mut unbuilt = unbuilt(why);
                unbuilt.built = built;
                self.doctests(ctx, filter, phase, sink, planned, &mut unbuilt, None);
                return Ok(unbuilt);
            }
        };
        built.binaries = binaries.iter().map(|binary| binary.id.clone()).collect();
        let part = funding.map_or(u32::MAX, crate::jobs::Funding::told);
        let part = part.min(planned.width);
        let binaries = configured(binaries, &runtime, part);
        ctx.launcher.authorize_native_cases()?;
        let inventory = {
            let _discover = fastgate_base::trace::target_span("test_discover", ctx.target);
            let choice = self.choice(filter, ctx.left_out);
            harness::discover(ctx, &binaries, choice, (planned.width, member), deadline)?
        };
        // A cold dependency chain needs the full compiler allocation. On a case slot
        // Cargo would build it one job at a time and keep the build folder locked.
        let needs_build = cold && planned.extra_libraries;
        let beside = (!needs_build && !ctx.exclusive_case_setup())
            .then(|| docs::beside::Doctests::new(self, ctx, planned, filter))
            .flatten();
        let (edited, package) = pool::edited::folders(ctx.root, ctx.changed, metadata);
        cargo::measure_programs(&mut built, &binaries, package);
        let pool = pool::Pool {
            ctx,
            extra: self.builds.and_then(|builds| builds.extra),
            deadline,
            fail_fast: matches!(self.schedule, Schedule::FailFast),
            member,
            width: planned.width,
            doctests: beside.as_ref(),
            edited: &edited,
        };
        let mut native = self.run_cases(&pool, filter, phase, sink, inventory);
        native.built = built;
        let begun = beside.and_then(docs::beside::Doctests::into_begun);
        self.doctests(ctx, filter, phase, sink, planned, &mut native, begun);
        super::part::reached(self, ctx, filter, member, planned, &libdir, native)
    }

    /// Runs the target's doctests after its cases, when it runs them and nothing failed to run, or
    /// reports those that ran beside them. After a failed build of the tests it runs none, as
    /// `cargo test` does, and says so beside the build's error.
    #[allow(clippy::too_many_arguments)]
    fn doctests(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &Phase,
        sink: &mut dyn ResultSink,
        planned: &Planned<'_>,
        native: &mut Executed,
        begun: Option<docs::Begun>,
    ) {
        if !planned.automatic_docs || planned.doc_packages.is_empty() {
            return;
        }
        if let Listing::Unbuilt(why) = &mut native.inventory {
            let said = "the target's doctests did not run, because its tests did not build";
            ctx.launcher.note(&format!("fastgate: {said}"));
            why.notes.push(said.into());
            return;
        }
        if !native.faults.is_empty() || !matches!(phase, Phase::Running) {
            return;
        }
        if begun.is_some() {
            ctx.launcher
                .note("fastgate: the doctests ran beside the cases, on one of the target's slots");
            let docs = self.doctest_pass(ctx, filter, sink, planned, 1, begun);
            docs::append(ctx, native, docs);
            return;
        }
        let docs = self.doctest_pass(ctx, filter, sink, planned, planned.width, None);
        docs::append(ctx, native, docs);
    }

    /// The doctest pass, of at most `tests` at once. Rustdoc compiles each doctest, so each Cargo
    /// call takes a turn among the run's builds, but it runs the tests too, so it is never wider
    /// than the target itself.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn doctest_pass(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
        planned: &Planned<'_>,
        tests: u32,
        begun: Option<docs::Begun>,
    ) -> Executed {
        let take = || {
            let jobs = |_: &crate::jobs::Funding| tests;
            let funding = self.funding.as_ref();
            super::shared::turn::fund(ctx, funding, (jobs, tests), &[], planned.deadline)
        };
        let turns = docs::Turns { tests, take: &take };
        let _docs = fastgate_base::trace::target_span("doctest", ctx.target);
        docs::run(self.settings, ctx, planned, filter, sink, turns, begun)
    }
}

/// The built `binaries` with the variables each of their processes gets. The loader, the package's
/// identity and the threads a case is told of have the final word over `runtime`.
pub(super) fn configured(
    binaries: Vec<cargo::Binary>,
    runtime: &cargo::Runtime,
    width: u32,
) -> Vec<Arc<cargo::Binary>> {
    let configured = binaries.into_iter().map(|mut binary| {
        binary.env.splice(..0, runtime.env.iter().cloned());
        binary.runner.clone_from(&runtime.runner);
        let threads = ("RUST_TEST_THREADS".into(), width.to_string());
        binary.env.push(threads);
        Arc::new(binary)
    });
    configured.collect()
}
