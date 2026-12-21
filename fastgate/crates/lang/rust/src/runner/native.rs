//! A target's tests as a member of the run's pool: Cargo builds them while each test binary's
//! cases start as soon as Cargo reports it linked, then every built binary is listed and the
//! cases that did not start early join the queue.

use super::{
    Planned, RustRunner, cargo, docs, early, harness, incomplete, pool, remaining, unbuilt,
};
use fastgate_diag::Diagnostic;
use fastgate_run::case::CaseId;
use fastgate_run::contract::{
    BuiltBinary, Executed, Filter, Listing, ResultSink, RunCtx, Schedule,
};
use fastgate_run::session::Phase;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// What the feeder gives back: what the result says of the build, the test executables as the
/// build left them, and the target's inventory or why its tests did not build.
struct Fed {
    proof: cargo::Proof,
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
        (member, database): (
            &pool::slots::Member,
            Option<&fastgate_run::database::TargetDatabase<'_>>,
        ),
        mut planned: Planned<'_>,
    ) -> fastgate_diag::Result<Executed> {
        let (metadata, deadline) = (planned.metadata, planned.deadline);
        let allowed = |id: &CaseId| self.allowed(filter, id);
        // Asked before the build: Cargo's answer can need a command whose retirement proof covers
        // the whole process tree, which cases started while Cargo builds would then be part of.
        if self.settings.build.group.is_some() {
            let picked = metadata.picked(ctx, &self.settings.build, deadline)?;
            planned.own = Some(picked.into_keys().cloned().collect());
        }
        let planned = &planned;
        let quiet = pool::quiet::Quiet::default();
        let early = early::Early {
            ctx,
            quiet: &quiet,
            metadata,
            own: planned
                .own
                .as_ref()
                .map(|own| (own, &self.settings.build.targets)),
            threads: planned.width.to_string(),
            runtime: cargo::runtime(ctx, metadata)?,
            choice: self.choice(filter, ctx.left_out),
            allowed: &allowed,
            member,
            deadline,
        };
        let beside = (!ctx.exclusive_case_setup())
            .then(|| docs::beside::Doctests::new(self.settings, ctx, planned, filter))
            .flatten();
        let edited = pool::edited::folders(ctx.root, ctx.changed, metadata);
        let pool = pool::Pool {
            ctx,
            deadline,
            fail_fast: matches!(self.schedule, Schedule::FailFast),
            case_wrap: &self.settings.case_wrap,
            database,
            member,
            quiet: &quiet,
            cap: self
                .settings
                .threads
                .map_or(usize::MAX, |threads| threads.get() as usize)
                .min(ctx.resource_case_limit() as usize),
            doctests: beside.as_ref(),
            edited: &edited,
        };
        let fed = pool::execute_fed(&pool, sink, |feed| self.feed(feed, &early, planned));
        let mut native = self.judged(&pool, filter, phase, sink, planned.width, fed)?;
        let begun = beside.and_then(docs::beside::Doctests::into_begun);
        self.doctests(
            ctx,
            filter,
            phase,
            sink,
            member,
            planned,
            &mut native,
            begun,
        );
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
            proof,
            tested,
            inventory,
        } = outcome?;
        let inventory = match inventory {
            Ok(inventory) => inventory,
            Err(why) => {
                let mut unbuilt = unbuilt(why);
                proof.add_to(&mut unbuilt);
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
        proof.add_to(&mut native);
        native.binaries = tested;
        Ok(native)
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
        member: &pool::slots::Member,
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
            let docs = self.doctest_pass(ctx, filter, sink, member, planned, 1, begun);
            docs::append(ctx, native, docs);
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
        let docs = self.doctest_pass(ctx, filter, sink, member, planned, planned.width, None);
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
        member: &pool::slots::Member,
        planned: &Planned<'_>,
        tests: u32,
        begun: Option<docs::Begun>,
    ) -> Executed {
        let take = || {
            let own = |_: &crate::jobs::Funding| tests;
            let funding = self.funding.as_ref();
            let turn = super::shared::turn::fund(ctx, funding, own, member, planned.deadline)?;
            // The call runs up to `tests` doctests at once, so it needs every slot.
            super::shared::take_back(ctx, member, planned.deadline)?;
            if !member.take_all() {
                remaining(ctx, planned.deadline)?;
                return Err(incomplete(
                    ctx,
                    "could not take back the target's own test slots",
                ));
            }
            Ok(turn)
        };
        let turns = docs::Turns { tests, take: &take };
        let _docs = fastgate_base::trace::target_span("doctest", ctx.target);
        docs::run(self.settings, ctx, planned, filter, sink, turns, begun)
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
        // From here the target's own work, listing and cases, runs on its own slots, which the
        // run's other targets may have used while it waited for its turn to build.
        let slots = super::shared::take_back(ctx, early.member, deadline)?;
        let cargo::BuiltTarget { build, proof } = built?;
        let binaries = match build {
            cargo::Build::Ready(binaries) => binaries,
            cargo::Build::Failed(why) => {
                return Ok(Fed {
                    proof,
                    tested: Vec::new(),
                    inventory: Err(why),
                });
            }
        };
        // Pinned before the case width joins each binary's variables, as the build left them.
        let tested: Vec<_> = binaries.iter().map(super::pinned).collect();
        let binaries: Vec<_> = binaries
            .into_iter()
            .map(|binary| Arc::new(early.configured(binary)))
            .collect();
        ctx.launcher
            .authorize_native_cases(super::clock::real(deadline))?;
        let inventory = {
            let _discover = fastgate_base::trace::target_span("test_discover", ctx.target);
            let _runs = super::clock::running();
            let width = width.min(u32::try_from(slots).unwrap_or(u32::MAX));
            harness::discover(ctx, &binaries, early.choice, width, deadline)?
        };
        match started {
            Some(started) => self.start_rest(feed, early, width, (&started, &binaries), &inventory),
            // A follower that stopped unexpectedly may have added cases it cannot account for.
            None => feed.discard(),
        }
        Ok(Fed {
            proof,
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
        let build = |stream| {
            cargo::build(
                early.ctx,
                &self.settings.build,
                planned,
                (early.member, stream),
                self.funding.as_ref(),
            )
        };
        // Until every binary has been listed, a missing module could invalidate the selection.
        if early.ctx.exclusive_case_setup() || !early.choice.prefixes.is_empty() {
            return (build(None), Some(Vec::new()));
        }
        let (watch, pieces) = early::channel();
        let stream = cargo::Stream {
            watch,
            quiet: early.quiet,
        };
        let done = &AtomicBool::new(false);
        std::thread::scope(|scope| {
            let follower =
                scope.spawn(move || early.follow(pieces, done, &|cases| feed.add(cases)));
            let built = build(Some(&stream));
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
        let doctests = feed.outlast_doctests(width, &checked.rest);
        feed.add(checked.rest);
        feed.close();
        feed.start_home(width, jobs, doctests);
        feed.release(checked.stale);
    }
}
