//! A target's tests as a member of the run's pool: Cargo builds them while each test binary's
//! cases start as soon as Cargo reports it linked, then every built binary is listed and the
//! cases that did not start early join the queue.

use super::{
    Planned, RustRunner, cargo, docs, early, harness, incomplete, pool, remaining, unbuilt,
};
use fastgate_diag::{Diagnostic, StaleBuildGuard};
use fastgate_run::case::CaseId;
use fastgate_run::contract::{
    BuiltBinary, CompiledInputs, Executed, Filter, ResultSink, RunCtx, Schedule, SharedBuild,
};
use fastgate_run::session::Phase;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// What the feeder gives back: the features the tests were built with, whether the target used
/// another target's build, any stale-build guard report, the observed compiled inputs, the test
/// executables as the build left them, and the target's inventory or why its tests did not build.
struct Fed {
    features: &'static str,
    shared_build: Option<SharedBuild>,
    stale_guard: Option<StaleBuildGuard>,
    compiled_inputs: Option<CompiledInputs>,
    tested: Vec<BuiltBinary>,
    inventory: Result<harness::Inventory, Diagnostic>,
}

type Built = cargo::BuiltTarget;

impl RustRunner<'_> {
    /// Builds, lists and runs the target's cases, then its doctests, as a member of the run's pool.
    pub(super) fn native(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
        member: &pool::slots::Member,
        planned: &Planned<'_>,
    ) -> fastgate_diag::Result<Executed> {
        let (metadata, deadline) = (planned.metadata, planned.deadline);
        let allowed = |id: &CaseId| self.allowed(filter, id);
        let own = match &self.settings.build.group {
            Some(_) => Some(own_packages(ctx, self, metadata, deadline)?),
            None => None,
        };
        let quiet = pool::quiet::Quiet::default();
        let early = early::Early {
            ctx,
            quiet: &quiet,
            metadata,
            own: own.as_ref().map(|own| (own, &self.settings.build.targets)),
            threads: planned.width.to_string(),
            choice: self.choice(filter),
            allowed: &allowed,
            member,
            deadline,
        };
        let pool = pool::Pool {
            ctx,
            deadline,
            fail_fast: matches!(self.schedule, Schedule::FailFast),
            case_wrap: &self.settings.case_wrap,
            member,
            quiet: &quiet,
            cap: self
                .settings
                .threads
                .map_or(usize::MAX, |threads| threads.get() as usize),
        };
        let fed = pool::execute_fed(&pool, sink, |feed| self.feed(feed, &early, planned));
        let mut native = self.judged(&pool, filter, phase, sink, planned.width, fed)?;
        self.doctests(ctx, filter, phase, sink, member, planned, &mut native);
        Ok(native)
    }

    /// The target's result once its feeder ended: its early and later cases when the feeder
    /// vouched for them, else every case run again.
    fn judged(
        &self,
        pool: &pool::Pool<'_, '_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
        width: u32,
        fed: pool::Fed<fastgate_diag::Result<Fed>>,
    ) -> fastgate_diag::Result<Executed> {
        let Some(outcome) = fed.feed else {
            return Err(incomplete(
                pool.ctx,
                "the Rust case feeder stopped unexpectedly",
            ));
        };
        let Fed {
            features,
            shared_build,
            stale_guard,
            compiled_inputs,
            tested,
            inventory,
        } = outcome?;
        let inventory = match inventory {
            Ok(inventory) => inventory,
            Err(why) => {
                let mut unbuilt = unbuilt(why, features);
                unbuilt.shared_build = shared_build;
                unbuilt.stale_guard = stale_guard;
                unbuilt.compiled_inputs = compiled_inputs;
                unbuilt.faults = fed.run.faults;
                return Ok(unbuilt);
            }
        };
        let mut native = if fed.discarded {
            pool.ctx.launcher.note(
                "native pool: the cases that started before the build ended could not be \
                 vouched for, so every case runs again",
            );
            let mut again = self.run_cases(pool, filter, phase, sink, width, inventory);
            let mut faults = fed.run.faults;
            faults.append(&mut again.faults);
            again.faults = faults;
            again
        } else {
            self.settle(fed.run, filter, phase, inventory)
        };
        native.build_mode = Some(features);
        native.shared_build = shared_build;
        native.stale_guard = stale_guard;
        native.compiled_inputs = compiled_inputs;
        native.binaries = tested;
        Ok(native)
    }

    /// Runs the target's doctests after its cases, when it runs them and nothing failed to run.
    #[allow(clippy::too_many_arguments)]
    fn doctests(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &Phase,
        sink: &mut dyn ResultSink,
        member: &pool::slots::Member,
        planned: &Planned<'_>,
        native: &mut Executed,
    ) {
        if !planned.automatic_docs
            || !native.faults.is_empty()
            || !matches!(phase, Phase::Running)
            || planned.doc_packages.is_empty()
        {
            return;
        }
        // Doctests run on the target's own width, so its slots come back from other targets.
        if !member.take_all() {
            native
                .faults
                .push(*remaining(ctx, planned.deadline).err().unwrap_or_else(|| {
                    incomplete(ctx, "could not take back the target's own test slots")
                }));
            return;
        }
        let docs = self
            .funded_doctests(ctx, filter, sink, member, planned)
            .unwrap_or_else(|why| Executed::stopped(*why));
        docs::append(ctx, native, docs);
    }

    /// The doctest pass. Rustdoc compiles each doctest, so a pass its output folder funds waits
    /// for the folder's other funded builds and then runs as wide as the folder's idle threads.
    fn funded_doctests(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
        member: &pool::slots::Member,
        planned: &Planned<'_>,
    ) -> fastgate_diag::Result<Executed> {
        // A pass with no doctest to compile neither waits for the folder's builds nor counts.
        let compiles = planned
            .doc_packages
            .iter()
            .any(|package| package.has_doctests);
        let funding = self
            .funding
            .as_ref()
            .filter(|_| compiles)
            .and_then(crate::jobs::Funding::outside_group);
        let funded = super::shared::funding::fund(ctx, (funding, None), member, planned.deadline)?;
        let width = docs::Width {
            own: planned.width,
            funded: funded.jobs(),
        };
        let _docs = fastgate_base::trace::target_span("doctest", ctx.target);
        Ok(docs::run(self.settings, ctx, planned, filter, sink, width))
    }

    /// The pool's feeder: builds the target's tests, starting each binary's cases as it links,
    /// then lists every built binary and adds the cases that did not start early. Early cases
    /// count only when their binary matches what the build gave; anything the feeder cannot vouch
    /// for is discarded.
    fn feed(
        &self,
        feed: &pool::Feed<'_, '_>,
        early: &early::Early<'_, '_>,
        planned: &Planned<'_>,
    ) -> fastgate_diag::Result<Fed> {
        let fed = self.build_and_list(feed, early, planned);
        if !matches!(
            fed,
            Ok(Fed {
                inventory: Ok(_),
                ..
            })
        ) {
            feed.discard();
        }
        fed
    }

    fn build_and_list(
        &self,
        feed: &pool::Feed<'_, '_>,
        early: &early::Early<'_, '_>,
        planned: &Planned<'_>,
    ) -> fastgate_diag::Result<Fed> {
        let (ctx, width, deadline) = (early.ctx, planned.width, planned.deadline);
        let (built, started) = self.build_following(feed, early, planned);
        // From here the target's own work, listing and cases, runs on its threads.
        super::shared::funding::mark(ctx, self.funding.as_ref(), early.member, deadline)?;
        let cargo::BuiltTarget {
            build: built,
            features,
            shared_build,
            stale_guard,
            compiled_inputs,
        } = built?;
        let binaries = match built {
            cargo::Build::Ready(binaries) => binaries,
            cargo::Build::Failed(why) => {
                return Ok(Fed {
                    features,
                    shared_build,
                    stale_guard,
                    compiled_inputs,
                    tested: Vec::new(),
                    inventory: Err(why),
                });
            }
        };
        // Pinned before the case width joins each binary's variables, as the build left them.
        let tested: Vec<_> = binaries.iter().map(super::pinned).collect();
        let binaries: Vec<_> = binaries
            .into_iter()
            .map(|mut binary| {
                binary
                    .env
                    .push(("RUST_TEST_THREADS".into(), width.to_string()));
                Arc::new(binary)
            })
            .collect();
        ctx.launcher.authorize_native_cases(deadline)?;
        let inventory = {
            let _discover = fastgate_base::trace::target_span("test_discover", ctx.target);
            harness::discover(ctx, &binaries, early.choice, width, deadline)?
        };
        match started {
            Some(started) => self.start_rest(feed, early, width, (&started, &binaries), &inventory),
            // A follower that stopped unexpectedly may have added cases it cannot account for.
            None => feed.discard(),
        }
        Ok(Fed {
            features,
            shared_build,
            stale_guard,
            compiled_inputs,
            tested,
            inventory: Ok(inventory),
        })
    }

    /// Runs Cargo while a follower reads its messages and starts each linked binary's cases.
    /// Gives the build and the binaries that started early, or `None` when the follower stopped
    /// unexpectedly.
    fn build_following(
        &self,
        feed: &pool::Feed<'_, '_>,
        early: &early::Early<'_, '_>,
        planned: &Planned<'_>,
    ) -> (fastgate_diag::Result<Built>, Option<Vec<early::Started>>) {
        let (watch, pieces) = early::channel();
        let stream = cargo::Stream {
            watch,
            quiet: early.quiet,
        };
        let done = &AtomicBool::new(false);
        std::thread::scope(|scope| {
            let follower =
                scope.spawn(move || early.follow(pieces, done, &|cases| feed.add(cases)));
            let built = cargo::build(
                early.ctx,
                &self.settings.build,
                planned,
                (early.member, Some(&stream)),
                self.funding.as_ref(),
            );
            done.store(true, Ordering::Release);
            (built, follower.join().ok())
        })
    }

    /// Judges the early binaries against the build, then adds the cases still to run and starts
    /// the target's own workers. Under fail-fast, or once the queue stopped, a stale binary's
    /// result may have stopped the run, and only a fresh start can tell, so the feeder discards.
    fn start_rest(
        &self,
        feed: &pool::Feed<'_, '_>,
        early: &early::Early<'_, '_>,
        width: u32,
        (started, binaries): (&[early::Started], &[Arc<cargo::Binary>]),
        inventory: &harness::Inventory,
    ) {
        let allowed = |id: &CaseId| self.allowed(early.choice.filter, id);
        let checked = early::check(started, binaries, inventory, &allowed);
        let fail_fast = matches!(self.schedule, Schedule::FailFast);
        if !checked.stale.is_empty() && (fail_fast || feed.stopped()) {
            feed.discard();
            return;
        }
        if !checked.stale.is_empty() {
            early.ctx.launcher.note(&format!(
                "native pool: {} test binaries started before the build ended did not match the \
                 built ones ({}); their cases run again",
                checked.stale.len(),
                checked.why.join(", ")
            ));
        }
        feed.forget(&checked.stale);
        let jobs = inventory
            .cases
            .iter()
            .filter(|case| allowed(&case.id))
            .count();
        feed.add(checked.rest);
        feed.close();
        feed.start_home(width, jobs);
        feed.release(checked.stale);
    }
}

/// The packages whose tests the target takes from its group's build.
fn own_packages(
    ctx: &RunCtx<'_>,
    runner: &RustRunner<'_>,
    metadata: &crate::metadata::runner::Metadata,
    deadline: std::time::Instant,
) -> fastgate_diag::Result<BTreeSet<String>> {
    Ok(metadata
        .picked(ctx, &runner.settings.build, deadline)?
        .into_keys()
        .cloned()
        .collect())
}
